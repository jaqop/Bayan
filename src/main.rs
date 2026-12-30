//! Bayan (بيان) — an Arabic-first, agent-ready terminal.
//!
//! Milestone M1: one window, one PowerShell over ConPTY, correct Arabic
//! shaping and BiDi from day one. Architecture mirrors EasyTer (Python/Qt),
//! whose regression suites serve as the behavioral specification.

// release builds are pure GUI apps: no companion console window
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// Off Windows the Win32 call graph is cfg'd out, so the items it was the
// only caller of look unused. They are live on the Windows build.
#![cfg_attr(not(windows), allow(dead_code))]

mod a11y;
mod aliases;
mod askpass;
mod awake;
mod bidi;
mod bidi_ctl;
mod bidi_table;
mod boxdraw;
mod bundled_fonts;
mod chrome;
mod claude_box;
mod claude_rows;
mod cli;
mod complete;
mod config;
mod config_watch;
mod context_menu;
mod copyclean;
mod copymode;
mod ctl;
mod damage;
#[cfg(windows)]
mod dll_search;
#[cfg(not(windows))]
mod dll_search {
    /// Windows selects FXC. There is no other variant on this target.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Dx12ShaderCompiler {
        Fxc,
    }

    pub(crate) fn dx12_shader_compiler() -> Dx12ShaderCompiler {
        Dx12ShaderCompiler::Fxc
    }

    pub(crate) fn harden_dll_search() {}
}
mod elevate;
mod esc;
mod fonts;
mod forwards;
mod frecency;
mod git_refs;
mod gpu;
mod groups;
mod handoff;
mod hkcu;
#[cfg(test)]
mod host_resize;
mod icon;
mod icons;
mod images;
mod input;
mod issues;
mod jumplist;
mod keep;
mod keybinds;
mod keyroute;
mod keys;
mod kitty;
mod lang;
mod latency;
mod layout;
mod layouts;
mod line_times;
mod link;
mod localpath;
#[cfg(test)]
mod look;
mod lua_host;
mod menu;
mod mouse;
mod mru;
mod mux;
mod osc7;
mod output_list;
mod pace;
mod pack;
mod paint;
mod pane_frame;
mod pane_log;
mod passlock;
mod paste;
mod pasted;
mod persist;
mod pick;
mod plugins;
mod portable;
mod posh;
mod process;
mod profiles;
mod project_search;
mod pty_writer;
mod render;
mod row_places;
mod screen;
mod screen_reader;
mod scroll;
mod scrollbar;
mod session_file;
mod sftp;
mod shellint;
mod shellintel;
mod shells;
mod side;
mod skin;
mod spell;
mod ssh;
mod status;
mod suggest;
mod telnet;
mod term;
mod theme;
mod toast;
mod tooltip;
mod trigger;
mod win32;

#[cfg(all(test, windows))]
#[path = "../vendor/portable-pty/src/win/conpty_bundle.rs"]
#[allow(dead_code)] // Same production file, compiled here for the security tests.
mod conpty_bundle;
#[cfg(all(test, windows))]
mod conpty_load;
#[cfg(all(test, windows))]
#[path = "../vendor/portable-pty/src/win/conpty_resolve.rs"]
// Vendored portable-pty code: its unsafe blocks are upstream's to document.
#[allow(clippy::undocumented_unsafe_blocks)]
mod conpty_resolve;
#[cfg(all(test, windows))]
#[path = "../vendor/portable-pty/src/win/reg_sz.rs"]
mod reg_sz;

/// rgb -> "#rrggbb" for the config file.
fn hex((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Geometry alone cannot identify a frame when its sampled textures changed.
fn frame_unchanged(
    same_size: bool,
    previous: &[u8],
    current: &[u8],
    resources_changed: bool,
) -> bool {
    same_size && !resources_changed && previous == current
}

/// The Windows caret rhythm; kitty's idea on top: stop after 15s idle.
const BLINK_MS: u128 = 530;
const BLINK_STOP: std::time::Duration = std::time::Duration::from_secs(15);
/// Busy-dot heartbeat. Only while the window is showing: a background tab's
/// green dot fades ~2s after its last output, and the tab bar is the only
/// thing this tick paints.
const BUSY_PULSE: std::time::Duration = std::time::Duration::from_millis(600);

/// What a paint request is allowed to do.
///
/// `Redraw` calls into winit. `Defer` does not: a minimized, hidden, or
/// occluded window must not enter `redraw` (that entry is what the idle
/// perf gate counts). The restore path asks again when the window becomes
/// visible; nothing is stored here. `Skip` is a background tab's grid while
/// the window is up — the bytes are already applied, and the busy-dot pulse
/// paints the tab bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaintGate {
    Redraw,
    Defer,
    Skip,
}

/// `on_screen` is the active tab's grid, or chrome (title, bell, cwd,
/// progress, the busy-dot pulse). A background tab's own grid is not.
fn gate_paint(window_shown: bool, on_screen: bool) -> PaintGate {
    if !window_shown {
        PaintGate::Defer
    } else if on_screen {
        PaintGate::Redraw
    } else {
        PaintGate::Skip
    }
}

/// The window can be drawn. Occluded, minimized, and quake-hidden are each
/// enough to stop every paint.
fn window_paints(occluded: bool, minimized: bool, hidden: bool) -> bool {
    !occluded && !minimized && !hidden
}

/// Windows reports a minimized window as a 0×0 client size, and
/// `Window::is_minimized` is the iconic bit. Either one means minimized.
/// `None` (the query failed) does not.
fn minimized_now(size_empty: bool, is_minimized: Option<bool>) -> bool {
    size_empty || is_minimized.unwrap_or(false)
}

/// Drop the minimized flag only when the OS shows a real client size and
/// says the window is not iconic. An unknown query keeps the flag, so a
/// failed `is_minimized` cannot resume painting on its own.
fn minimized_cleared(size_empty: bool, is_minimized: Option<bool>) -> bool {
    !size_empty && is_minimized == Some(false)
}

/// One paint when the window goes from not showing to showing. A later
/// event in the same restore must not ask again just because it also
/// noticed.
fn became_shown(was_shown: bool, now_shown: bool) -> bool {
    !was_shown && now_shown
}

/// Visual deadlines the loop may arm, before visibility is applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WakeInputs {
    shown: bool,
    /// When the busy dot of a background tab is next drawn, while one works.
    dot: Option<Instant>,
    blink: Option<Instant>,
    scroll: Option<Instant>,
    scrollbar: Option<Instant>,
    notice: Option<Instant>,
    /// The next second of a running command's timeout countdown.
    countdown: Option<Instant>,
    /// The next frame of the optional cursor trail.
    trail: Option<Instant>,
    /// Screen reader. Not a paint, so it still wakes a hidden window.
    reader: Option<Instant>,
    tooltip: Option<Instant>,
    /// Output waiting for its turn to be drawn ([`pace`]).
    output: Option<Instant>,
    /// The side panel wants its list read again.
    side: Option<Instant>,
}

/// The next `ControlFlow` deadline, and whether the busy-dot pulse paints
/// on this turn. `wake == None` is `ControlFlow::Wait`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WakePlan {
    pulse_redraw: bool,
    wake: Option<Instant>,
}

fn plan_idle(now: Instant, pulse: std::time::Duration, src: WakeInputs) -> WakePlan {
    let mut wake: Option<Instant> = None;
    let mut push = |at: Option<Instant>| {
        if let Some(at) = at {
            wake = Some(wake.map_or(at, |earliest| earliest.min(at)));
        }
    };
    // Each of these is due once and then again after a frame. "While a tab is
    // busy" was the rule before, and then every frame asked for the next one.
    let due = |at: Option<Instant>| at.is_some_and(|at| now >= at);
    let pulse_redraw = src.shown && (due(src.dot) || due(src.countdown) || due(src.trail));
    // A due one is asked for on this turn; the timer is for the one after.
    let after = |at: Option<Instant>| at.map(|at| if now >= at { now + pulse } else { at });
    if src.shown {
        push(after(src.dot));
        push(src.blink);
        push(src.scroll);
        push(src.scrollbar);
        push(src.notice);
        push(after(src.countdown));
        push(src.trail);
        push(src.tooltip);
        push(src.output);
        push(src.side);
    }
    push(src.reader);
    WakePlan { pulse_redraw, wake }
}

/// `BAYAN_TAP` waits this long after the last PTY read before the first key,
/// so the prompt's own output is not paired with the sample.
const TAP_QUIET: std::time::Duration = std::time::Duration::from_millis(500);
/// Far enough apart that a key is not dropped as part of the previous
/// sample's burst (`latency::STALE` is 1s; a gap under the echo time
/// coalesces samples).
const TAP_GAP: std::time::Duration = std::time::Duration::from_millis(150);
/// How often the minimized-redraw probe pokes its background tab.
const BUSY_PUMP: std::time::Duration = std::time::Duration::from_millis(500);

/// The shortcuts editor overlay's state.
#[derive(Default)]
struct ShortcutsState {
    sel: usize,
    /// waiting for the new chord's keypress
    capturing: bool,
    /// a one-shot footer message (conflict / invalid chord)
    flash: Option<String>,
}

/// What the close guard is protecting (confirm_close setting).
#[derive(Clone, Copy)]
enum CloseTarget {
    /// the focused pane of tab .0 (Ctrl+Shift+W)
    Pane(usize, usize),
    /// every pane in tab .0 (the tab-bar close control)
    Tab(usize),
    /// the tabs beside the one that holds pane `keep`, or only those after
    /// it. A pane id, because tabs can shift while the card is up.
    Beside { keep: u64, after: bool },
    /// the whole window (the titlebar X)
    Window,
}

fn consume_guard_release(pending: &mut bool, state: ElementState, button: MouseButton) -> bool {
    if *pending && button == MouseButton::Left {
        *pending = false;
        state == ElementState::Released
    } else {
        false
    }
}

/// The system notification sound (bell mode "sound"). Async — never blocks
/// the UI thread.
fn beep() {
    #[cfg(windows)]
    {
        // SAFETY: MessageBeep takes one integer sound type and no pointers,
        // and is safe to call from any thread.
        unsafe {
            // windows-sys files MessageBeep under Diagnostics::Debug (user32's
            // winuser.h function, but that's where the metadata puts it)
            windows_sys::Win32::System::Diagnostics::Debug::MessageBeep(0);
        }
    }
}

/// The quake hotkey (Ctrl+Alt+`) fires from ANYWHERE via RegisterHotKey;
/// winit's msg hook flags it and about_to_wait toggles the window.
static QUAKE_HIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// A toast/tray click wants the window raised (summon, never hide).
static SUMMON_HIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// `WM_SETTINGCHANGE` / `WM_SYSCOLORCHANGE` / `WM_THEMECHANGED` arrived.
/// Those are sent straight to WindowProc, so winit's queue hook never sees
/// them. The subclass (or the thread's call-wnd hook) sets this bit, and
/// `about_to_wait` re-reads.
static A11Y_DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// One subclass id, and the call-wnd hook if the subclass export is missing.
const A11Y_SUBCLASS_ID: usize = 0xB1A5;
static A11Y_HOOK: std::sync::atomic::AtomicPtr<core::ffi::c_void> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
/// The top-level window that hook belongs to. `WH_CALLWNDPROC` sees every
/// window on the thread, so only this hwnd's `WM_NCDESTROY` may remove it.
static A11Y_HWND: std::sync::atomic::AtomicPtr<core::ffi::c_void> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
const QUAKE_ID: usize = 0xB1AA;

/// The letter a Ctrl+<letter> event represents, resolved the way real
/// terminals do it: by the PHYSICAL key position first. This is what makes
/// Ctrl+C/Ctrl+F work on an Arabic keyboard layout, where the F key's
/// logical character is "ب" — and it also covers the Windows quirk of Ctrl
/// composing C0 control chars into the logical key (Ctrl+F = '\u{6}').
fn key_letter(event: &KeyEvent) -> Option<char> {
    key_letter_of(event.physical_key, &event.logical_key)
}

fn key_letter_of(
    physical: winit::keyboard::PhysicalKey,
    logical: &winit::keyboard::Key,
) -> Option<char> {
    if let winit::keyboard::PhysicalKey::Code(c) = physical {
        if let Some(l) = keys::pc101_unshifted(c).filter(char::is_ascii_lowercase) {
            return Some(l);
        }
    }
    ctrl_letter(logical)
}

/// The preset `dir` steps away from the nearest one at or above `cur`
/// (the last preset when `cur` is past them all), clamped to the list.
fn step_preset<T: PartialOrd + Copy>(steps: &[T], cur: T, dir: i32) -> T {
    let i = steps
        .iter()
        .position(|&s| s >= cur)
        .unwrap_or(steps.len() - 1) as i32;
    steps[(i + dir).clamp(0, steps.len() as i32 - 1) as usize]
}

/// Fallback for events without a physical letter key (VK_PACKET injection,
/// exotic hardware): decode from the logical key, including Windows'
/// pre-composed control chars.
fn ctrl_letter(key: &Key) -> Option<char> {
    if let Key::Character(s) = key {
        let c = s.chars().next()?;
        if ('\u{1}'..='\u{1a}').contains(&c) {
            return Some((c as u8 + 96) as char); // \x06 -> 'f'
        }
        if c.is_ascii_alphabetic() {
            return Some(c.to_ascii_lowercase());
        }
    }
    None
}

/// The literal-text search core, GUI-free so a real Term can exercise it in
/// tests: step past the current hit, search in `dir`, wrap from the far end.
pub(crate) fn find_match<T: alacritty_terminal::event::EventListener>(
    t: &mut alacritty_terminal::term::Term<T>,
    query: &str,
    hl: &Option<Match>,
    dir: Direction,
) -> Option<Match> {
    find_match_mode(t, query, hl, dir, false)
}

/// Hits are counted up to this many; past it the bar shows `1000+`. The
/// walk holds the terminal lock, so it must end on a full scrollback of
/// one-character hits.
const SEARCH_COUNT_CAP: usize = 1000;

/// Where the current hit sits among all hits, top of the scrollback first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SearchCount {
    /// 1-based position of the current hit. `None` when there is no current
    /// hit or it lies past the cap.
    at: Option<usize>,
    total: usize,
    /// The walk stopped at `SEARCH_COUNT_CAP`; `total` is a floor.
    capped: bool,
}

/// What the bar shows after the query. Filled by Enter; typing clears it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum SearchStatus {
    /// Nothing searched yet for this query.
    #[default]
    Idle,
    Counted(SearchCount),
    /// Regex mode and the query does not compile.
    BadPattern,
}

/// The pattern that finds `query` as it stands. A cell keeps the marks of its
/// letter apart and the search reads only the letter, so tashkeel and niqqud
/// come out of the query: with them it would find nothing.
fn literal_pattern(query: &str) -> String {
    let bare: String = query.chars().filter(|c| !bidi::is_combining(*c)).collect();
    term::regex_escape(if bare.is_empty() { query } else { &bare })
}

/// What to look for in a pane where Claude runs, whose rows may hold
/// right-to-left text in either order: the words as typed, and as Claude lays
/// them out. `None` when the two are the same.
fn claude_search_pattern(query: &str) -> Option<String> {
    let sent = bidi::visual_orders(query);
    (!sent.is_empty()).then(|| {
        std::iter::once(query)
            .chain(sent.iter().map(String::as_str))
            .map(literal_pattern)
            .collect::<Vec<_>>()
            .join("|")
    })
}

/// The hits of `query` between two lines, in reading order.
pub(crate) fn matches_between<T>(
    t: &alacritty_terminal::term::Term<T>,
    query: &str,
    regex: bool,
    (top, bottom): (i32, i32),
) -> Vec<Match> {
    let pattern = if regex {
        query.to_string()
    } else {
        literal_pattern(query)
    };
    let Ok(mut rs) = RegexSearch::new(&pattern) else {
        return Vec::new();
    };
    let top = top.max(-(t.grid().history_size() as i32));
    let start = Point::new(Line(top), Column(0));
    let end = Point::new(Line(bottom), Column(t.columns().saturating_sub(1)));
    let mut found: Vec<Match> = Vec::new();
    for m in
        alacritty_terminal::term::search::RegexIter::new(start, end, Direction::Right, t, &mut rs)
    {
        // a start that does not advance is the iterator come back around
        if found.last().is_some_and(|last| m.start() <= last.end()) || *m.start() > end {
            break;
        }
        found.push(m);
    }
    found
}

/// Count the hits of `query` over the whole scrollback, literal or regex
/// as [`find_match_mode`] reads it. `None` is a pattern that does not compile.
pub(crate) fn count_matches<T>(
    t: &alacritty_terminal::term::Term<T>,
    query: &str,
    hl: &Option<Match>,
    regex: bool,
) -> Option<SearchCount> {
    use alacritty_terminal::term::search::RegexIter;
    let pattern = if regex {
        query.to_string()
    } else {
        literal_pattern(query)
    };
    let mut rs = RegexSearch::new(&pattern).ok()?;
    let start = Point::new(Line(-(t.grid().history_size() as i32)), Column(0));
    let end = Point::new(
        Line(t.screen_lines() as i32 - 1),
        Column(t.columns().saturating_sub(1)),
    );
    let mut count = SearchCount {
        at: None,
        total: 0,
        capped: false,
    };
    let mut last: Option<Point> = None;
    for m in RegexIter::new(start, end, Direction::Right, t, &mut rs) {
        // the iterator steps with wrapping arithmetic: a start that does
        // not advance means it came back around
        if last.is_some_and(|p| *m.start() <= p) {
            break;
        }
        if count.total == SEARCH_COUNT_CAP {
            count.capped = true;
            break;
        }
        last = Some(*m.start());
        count.total += 1;
        if hl.as_ref().is_some_and(|h| h.start() == m.start()) {
            count.at = Some(count.total);
        }
    }
    Some(count)
}

/// The count at the end of the search field: `2/17`, `1000+`,
/// no matches, or an invalid pattern. Live while typing; Enter steps.
fn search_tail(status: SearchStatus) -> String {
    match status {
        SearchStatus::Idle => String::new(),
        SearchStatus::BadPattern => tr("تعبير غير صالح", "invalid pattern").to_string(),
        SearchStatus::Counted(c) if c.total == 0 => tr("لا نتائج", "no matches").to_string(),
        SearchStatus::Counted(c) => {
            let plus = if c.capped { "+" } else { "" };
            match c.at {
                Some(at) => format!("\u{2066}{at}/{}{plus}\u{2069}", c.total),
                None => format!("\u{2066}{}{plus}\u{2069}", c.total),
            }
        }
    }
}

/// Argv for the process Ctrl+Shift+N starts. An elevated window keeps the
/// elevation rule: its child is told `--elevated` and nothing else, and
/// being elevated already it starts without a second UAC prompt.
fn new_window_args(elevated: bool) -> [&'static str; 1] {
    if elevated {
        ["--elevated"]
    } else {
        ["--new-window"]
    }
}

/// The command a duplicated tab starts: the focused pane's own. `None`
/// (a pane that lives in the mux server, or one with no recorded command)
/// falls back to the shell a new tab would get.
fn duplicate_command(pane_command: &str, in_mux: bool) -> Option<String> {
    (!in_mux && !pane_command.trim().is_empty()).then(|| pane_command.to_string())
}

pub(crate) fn find_match_mode<T: alacritty_terminal::event::EventListener>(
    t: &mut alacritty_terminal::term::Term<T>,
    query: &str,
    hl: &Option<Match>,
    dir: Direction,
    regex: bool,
) -> Option<Match> {
    find_match_from(t, query, hl, dir, regex, None)
}

/// [`find_match_mode`] with an explicit start point. Live search passes the
/// bottom of the CURRENT view so typing highlights what the user can see,
/// without scrolling to it.
pub(crate) fn find_match_from<T: alacritty_terminal::event::EventListener>(
    t: &mut alacritty_terminal::term::Term<T>,
    query: &str,
    hl: &Option<Match>,
    dir: Direction,
    regex: bool,
    from: Option<Point>,
) -> Option<Match> {
    let pattern = if regex {
        query.to_string()
    } else {
        literal_pattern(query)
    };
    let Ok(mut rs) = RegexSearch::new(&pattern) else {
        return None;
    };
    let cols = t.columns();
    let top = -(t.grid().history_size() as i32);
    let bottom = t.screen_lines() as i32 - 1;
    let origin = from.unwrap_or_else(|| match hl {
        Some(m) => {
            let p = if matches!(dir, Direction::Right) {
                *m.end()
            } else {
                *m.start()
            };
            step_point(p, cols, top, bottom, dir)
        }
        None => Point::new(Line(bottom), Column(cols.saturating_sub(1))),
    });
    let side = if matches!(dir, Direction::Right) {
        Side::Left
    } else {
        Side::Right
    };
    t.search_next(&mut rs, origin, dir, side, None).or_else(|| {
        // wrap around from the far end
        let wrap = match dir {
            Direction::Left => Point::new(Line(bottom), Column(cols.saturating_sub(1))),
            Direction::Right => Point::new(Line(top), Column(0)),
        };
        t.search_next(&mut rs, wrap, dir, side, None)
    })
}

/// Minimum gap between two toasts a PROGRAM asked for. Terminal output is
/// not trusted: a loop emitting OSC 777 (or `cat` of a file full of them)
/// would otherwise fire one balloon per read chunk and bury the
/// notification centre under text Bayan appears to have written itself.
const TOAST_MIN_GAP: std::time::Duration = std::time::Duration::from_secs(5);

/// May a PTY-triggered toast fire now? `last` is when one last did.
fn toast_due(last: Option<Instant>, now: Instant, gap: std::time::Duration) -> bool {
    last.is_none_or(|t| now.duration_since(t) >= gap)
}

/// The active tab index after tab `removed` leaves a list of `len` tabs.
/// A background tab whose shell exits sits at a LOWER index than the active
/// one often enough (the first tab is the one people leave running): the
/// active index must slide down with it, or focus lands on the wrong tab.
/// The bool is whether the tab on screen is now a different one, which needs
/// the same resets as switching to it.
fn active_after_remove(active: usize, removed: usize, len_after: usize) -> (usize, bool) {
    if len_after == 0 {
        return (0, false);
    }
    let a = if removed < active { active - 1 } else { active };
    (a.min(len_after - 1), removed == active)
}

/// One cell step in the search direction, clamped to the buffer (used to
/// move the search origin past the current hit so Enter advances).
fn step_point(p: Point, cols: usize, top: i32, bottom: i32, dir: Direction) -> Point {
    match dir {
        Direction::Right => {
            if p.column.0 + 1 < cols {
                Point::new(p.line, Column(p.column.0 + 1))
            } else if p.line.0 < bottom {
                Point::new(Line(p.line.0 + 1), Column(0))
            } else {
                p
            }
        }
        Direction::Left => {
            if p.column.0 > 0 {
                Point::new(p.line, Column(p.column.0 - 1))
            } else if p.line.0 > top {
                Point::new(Line(p.line.0 - 1), Column(cols.saturating_sub(1)))
            } else {
                p
            }
        }
    }
}

/// Most tabs a restored session brings back (each one is a shell process).
const MAX_RESTORED_TABS: usize = 32;

/// Panes in one tab. `split` and session restore both stop here, so a
/// saved tab whose shells come back cannot grow past the live cap.
const MAX_PANES_PER_TAB: usize = layouts::PANES_CAP;

/// The smallest pane a split may leave past the fourth, in columns and rows.
const MIN_SPLIT_CELLS: (f32, f32) = (20.0, 4.0);

/// A `BAYAN_*` debug hook from the environment (BAYAN-010). The hooks can
/// type into the shell (`BAYAN_TYPE`), drive the clipboard (`BAYAN_PASTE`)
/// and log to `%TEMP%` (`BAYAN_PROFILE`), so anything that could set
/// Bayan's environment — a shortcut, a parent process — would get those
/// powers. They exist for the build → launch → screenshot loop, so they are
/// compiled into debug builds and into a release build only on request:
/// `cargo build --release --features dev-hooks`. Everywhere else every hook
/// reads as unset.
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn dev_hook(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name)
}

#[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
fn dev_hook(_name: &str) -> Option<std::ffi::OsString> {
    None
}

/// Startup timeline profiling (EasyTer's `EASYTER_PROFILE` pattern): set
/// BAYAN_PROFILE=1 and marks land in %TEMP%\bayan_profile.log. Zero cost
/// when unset; a file because release builds have no console.
mod prof {
    use std::io::Write;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    static T0: OnceLock<Instant> = OnceLock::new();

    pub fn init() {
        T0.get_or_init(Instant::now);
        if super::dev_hook("BAYAN_PROFILE").is_some() {
            let _ = std::fs::write(std::env::temp_dir().join("bayan_profile.log"), "");
        }
    }

    /// Whether marks are being recorded; lets a caller skip building one.
    /// Read once: the reader thread asks on every PTY read.
    pub fn on() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| super::dev_hook("BAYAN_PROFILE").is_some())
    }

    static LATENCY: std::sync::Mutex<crate::latency::Latency> =
        std::sync::Mutex::new(crate::latency::Latency::new());

    fn latency() -> std::sync::MutexGuard<'static, crate::latency::Latency> {
        LATENCY
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A key's bytes reached the focused pane; `arrived` is when winit
    /// delivered the key. Nothing about the key itself is recorded.
    pub fn key_sent(arrived: Instant) {
        if on() {
            latency().key_sent(arrived);
        }
    }

    /// A PTY read returned (any pane).
    pub fn output_read() {
        if on() {
            latency().output_read(Instant::now());
        }
    }

    /// One PTY read on the reader thread: time blocked in `read`, waiting
    /// for the terminal lock, and holding it. Summed and marked about once
    /// a second, so a slow flood says which of the three it waited on.
    pub fn reader_read(bytes: usize, read_wait: Duration, lock_wait: Duration, held: Duration) {
        if !on() {
            return;
        }
        struct Tally {
            since: Option<Instant>,
            reads: u64,
            bytes: u64,
            read_wait: Duration,
            lock_wait: Duration,
            held: Duration,
        }
        static TALLY: std::sync::Mutex<Tally> = std::sync::Mutex::new(Tally {
            since: None,
            reads: 0,
            bytes: 0,
            read_wait: Duration::ZERO,
            lock_wait: Duration::ZERO,
            held: Duration::ZERO,
        });
        let mut t = TALLY
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let since = *t.since.get_or_insert_with(Instant::now);
        t.reads += 1;
        t.bytes += bytes as u64;
        t.read_wait += read_wait;
        t.lock_wait += lock_wait;
        t.held += held;
        if since.elapsed() >= Duration::from_secs(1) {
            let ms = |d: Duration| d.as_secs_f64() * 1000.0;
            mark(&format!(
                "reader reads={} bytes={} read_wait_ms={:.0} lock_wait_ms={:.0} held_ms={:.0}",
                t.reads,
                t.bytes,
                ms(t.read_wait),
                ms(t.lock_wait),
                ms(t.held)
            ));
            t.since = Some(Instant::now());
        }
    }

    /// Times a stretch of the UI thread while profiling: `redraw()` as a
    /// whole (0), `gpu.render` inside it (1), and the wait for a swapchain
    /// buffer inside that (2). Summed and marked about
    /// once a second beside the reader's tally.
    pub struct Span(Option<(usize, Instant)>);

    pub fn span(kind: usize) -> Span {
        Span(on().then(|| (kind, Instant::now())))
    }

    impl Drop for Span {
        fn drop(&mut self) {
            let Some((kind, at)) = self.0 else { return };
            // When the last mark went out, then (count, time) per kind.
            type Tally = (Option<Instant>, [(u64, Duration); 3]);
            static TALLY: std::sync::Mutex<Tally> =
                std::sync::Mutex::new((None, [(0, Duration::ZERO); 3]));
            let mut t = TALLY
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let since = *t.0.get_or_insert_with(Instant::now);
            t.1[kind].0 += 1;
            t.1[kind].1 += at.elapsed();
            if kind == 0 && since.elapsed() >= Duration::from_secs(1) {
                let ms = |d: Duration| d.as_secs_f64() * 1000.0;
                mark(&format!(
                    "ui redraws={} redraw_ms={:.0} renders={} render_ms={:.0} buffer_wait_ms={:.0}",
                    t.1[0].0,
                    ms(t.1[0].1),
                    t.1[1].0,
                    ms(t.1[1].1),
                    ms(t.1[2].1)
                ));
                t.0 = Some(Instant::now());
            }
        }
    }

    /// A frame went to the GPU.
    pub fn frame_presented() {
        if !on() {
            return;
        }
        let mut l = latency();
        if let Some(s) = l.frame_presented(Instant::now()) {
            mark(&format!(
                "latency key->pty-output {:.1} ms, key->frame {:.1} ms",
                s.to_output_ms, s.to_frame_ms
            ));
            if let Some(summary) = l.summary() {
                mark(&summary);
            }
        }
    }

    /// `redraw()` was entered. The idle probe diffs this against `presents`:
    /// a requested frame that the differential path or an occluded swapchain
    /// drops still counts here.
    pub fn note_redraw() {
        note_frame(true);
    }

    /// `gpu.render` returned a real present (not Occluded / lost).
    pub fn note_present() {
        note_frame(false);
    }

    fn frame_counters() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| {
            super::dev_hook("BAYAN_PROFILE").is_some()
                && super::dev_hook("BAYAN_FRAME_COUNTERS").is_some()
        })
    }

    fn note_frame(redraw: bool) {
        if !frame_counters() {
            return;
        }
        // One writer so the file is never a mix of two snapshots.
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        static REDRAWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        static PRESENTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let (redraws, presents) = if redraw {
            (
                REDRAWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1,
                PRESENTS.load(std::sync::atomic::Ordering::Relaxed),
            )
        } else {
            (
                REDRAWS.load(std::sync::atomic::Ordering::Relaxed),
                PRESENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1,
            )
        };
        publish_frame_counters(redraws, presents);
    }

    pub(crate) fn frame_counter_line(redraws: u64, presents: u64) -> String {
        format!("redraws={redraws} presents={presents}\n")
    }

    fn publish_frame_counters(redraws: u64, presents: u64) {
        let dir = std::env::temp_dir();
        let dest = dir.join("bayan_frame_counters.txt");
        let tmp = dir.join("bayan_frame_counters.tmp");
        if std::fs::write(&tmp, frame_counter_line(redraws, presents)).is_err() {
            return;
        }
        replace_frame_counters(&tmp, &dest);
    }

    /// Replace `dest` with `from` in one directory operation so a reader
    /// never observes a half-written line.
    #[cfg(windows)]
    fn replace_frame_counters(from: &std::path::Path, to: &std::path::Path) {
        use std::os::windows::ffi::OsStrExt;
        let wide = |path: &std::path::Path| -> Vec<u16> {
            path.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let from_w = wide(from);
        let to_w = wide(to);
        // SAFETY: both buffers are NUL-terminated wide paths and live for
        // the call. A zero return leaves `from` in place; the next publish
        // overwrites that temp name.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::MoveFileExW(
                from_w.as_ptr(),
                to_w.as_ptr(),
                windows_sys::Win32::Storage::FileSystem::MOVEFILE_REPLACE_EXISTING
                    | windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            let _ = std::fs::remove_file(from);
        }
    }

    #[cfg(not(windows))]
    fn replace_frame_counters(from: &std::path::Path, to: &std::path::Path) {
        let _ = std::fs::rename(from, to);
    }

    pub fn mark(label: &str) {
        if !on() {
            return;
        }
        let t0 = *T0.get_or_init(Instant::now);
        let line = format!(
            "{:9.1} ms  {}\n",
            t0.elapsed().as_secs_f64() * 1000.0,
            label
        );
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(std::env::temp_dir().join("bayan_profile.log"))
        {
            let _ = f.write_all(line.as_bytes());
        }
    }

    #[cfg(test)]
    mod frame_counter_tests {
        use super::frame_counter_line;

        #[test]
        fn the_counter_file_is_one_line() {
            assert_eq!(frame_counter_line(0, 0), "redraws=0 presents=0\n");
            assert_eq!(frame_counter_line(4, 1), "redraws=4 presents=1\n");
        }
    }
}

use lang::tr;
use render::settings::{Control, MenuBox, Row, Spot, TileStep, Value};
use std::sync::Arc;
use std::time::Instant;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::Selection;
use alacritty_terminal::term::search::{Match, RegexSearch};
use alacritty_terminal::term::TermMode;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, KeyEvent, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

use term::{Session, TermSize};

/// One bounded sftp batch run, as the background thread reports it.
/// `ok` is the child's exit status: sftp batch mode aborts on the first
/// failing command, so a success means every command in the batch ran.
pub struct SftpReply {
    gen: u64,
    /// The connection in [`askpass::Asks`]; 0 when it could not ask.
    run: u64,
    /// The server let us in, whatever the step came to.
    logged_in: bool,
    op: sftp::Op,
    ok: bool,
    stdout: String,
    stderr: String,
}

/// One running port forward: the spec it runs, the contained child, and
/// the job guard whose drop kills the tree. A forward never outlives the
/// window.
struct ForwardRun {
    spec: forwards::Spec,
    child: std::sync::Arc<std::sync::Mutex<std::process::Child>>,
    _job: Option<process::JobGuard>,
    /// While it lives, this connection may ask for a password.
    ask: Option<askpass::Run>,
}

/// The SFTP browser: one host, one remote cwd, one listing. Operations
/// run as bounded background sftp batches; `busy` gates new ones.
struct SftpBrowser {
    token: String,
    identity: ssh::IdentityChoice,
    cwd: String,
    entries: Vec<sftp::Entry>,
    /// Every name in `cwd`, for an upload not to replace.
    names: Vec<String>,
    busy: bool,
    /// Every step is a new login. Wiped when the browser closes.
    answers: askpass::Kept,
    /// The connection of a listing under way, which nobody waits for once
    /// the browser is closed.
    listing: Option<u64>,
}

/// One open workspace project search: the gated root, the live query, the
/// hits collected so far, and the cancel flag for the background walk.
/// `project_gen` drops batches from a walk the query has already moved past.
struct ProjectState {
    root: std::path::PathBuf,
    query: String,
    hits: Vec<project_search::Hit>,
    truncated: bool,
    done: bool,
    error: Option<String>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

pub enum UserEvent {
    ShellProfiles(Vec<shells::Shell>),
    /// New PTY output was parsed in tab `id`: repaint (and busy-dot it).
    Wakeup(u64),
    /// Tab `id`'s emulator answers its child (DSR/DA replies TUIs block on).
    PtyWrite(u64, String),
    /// Input was rejected or the background pipe writer failed.
    PtyWriteFailed(u64, String),
    /// Pane `id`'s log file could not be written; its logging has stopped.
    LogFailed(u64, String),
    /// The font system finished loading on its background thread.
    RendererReady(Box<render::Renderer>),
    /// `App::warm_gpu` has its answer: the GPU can take over the window.
    GpuWarm,
    /// The fast route's graphics card is open (`screen::Software`).
    CardReady,
    /// Pane `id` asked to set the clipboard via OSC 52. Applied only when
    /// `allow_osc52_write` says so — the default is to drop it, and a write
    /// from any pane but the focused one of the active tab is dropped too.
    ClipboardSet(u64, String),
    /// Read request: opt-in, active-pane focus, and explicit approval required.
    ClipboardLoad(u64, alacritty_terminal::term::ClipboardType),
    /// Pane `id`'s shell reported its working directory (OSC 7 or OSC 9;9).
    Cwd(u64, String),
    /// Pane `id` rang the bell (Claude waiting for an approval).
    Bell(u64),
    /// A command that ran ≥6s in pane `id` just finished (ok?).
    CommandFinished(u64, term::CmdOutcome),
    /// Pane `id`'s program asked for a desktop notification (title, body).
    Notify(u64, String, String),
    /// Pane `id` reported OSC 9;4 progress (None clears it).
    Progress(u64, Option<term::Progress>),
    /// Pane `id`'s program changed what it says it is doing (OSC 7501).
    Status(u64, Option<status::Summary>),
    /// The prompt picker's worker rendered one preview: (generation, row,
    /// ANSI). Dropped when the picker that asked is no longer open.
    PoshPreview(u64, usize, Option<Vec<u8>>),
    /// Highlight rows a burst did not run: (generation, rows). The picker
    /// clears those claims so a later visit can ask again.
    PoshDropped(u64, Vec<usize>),
    /// A list the side panel asked for.
    Side(side::Reply),
    /// A branch or ref names, read from a repository's files.
    Git(git_refs::Reply),
    /// A pasted picture is on the disk, for this pane.
    Picture(u64, Result<std::path::PathBuf, String>),
    /// The spell checker's answer about one word.
    Spelled(String, spell::Verdict),
    /// Pane `id`'s shell exited.
    Exit(u64),
    /// A link open failed, or `settle` refused it, off the UI thread.
    /// `reason` is already [`link::RefuseReason::label`].
    LinkFailed {
        reason: String,
        shown: String,
    },
    /// Elevated `path:line` with no Program Files `Code.exe`. The card shows
    /// the full path; Enter reveals it in Explorer.
    LinkConfirm {
        path: String,
    },
    /// ssh asks for a password, or about a server it does not know.
    Ask(askpass::Question),
    /// One bounded sftp batch finished. The generation drops replies the
    /// browser has already moved past (Esc ended it, or a newer run began).
    Sftp(SftpReply),
    /// One bounded project-search batch from the background walk. The
    /// generation drops batches the query has already moved past.
    ProjectSearch {
        gen: u64,
        batch: project_search::Batch,
    },
    /// One control-API request line; the response goes back on `tx`, which
    /// the pipe thread writes to the client. Handled on the UI thread.
    Ctl {
        line: String,
        tx: std::sync::mpsc::Sender<String>,
    },
    /// A port forward's `ssh -N` child exited on its own (a refused bind
    /// exits too: ExitOnForwardFailure). A manual stop removes the run
    /// first, so this only fires for an unexpected end.
    /// The child that ended, and what it said.
    ForwardExit(
        std::sync::Weak<std::sync::Mutex<std::process::Child>>,
        String,
    ),
    /// `config.json` changed on disk (or failed to parse). Never a panel save.
    ConfigReloaded(config_watch::ReloadMsg),
    /// AccessKit: a reader connected, asked for an action, or disconnected.
    /// The proxy path delivers these; the tree is built only on the first.
    AccessKit(accesskit_winit::Event),
}

/// A one-line notice for a config reload. A parse error stays until the file
/// is valid. A "takes effect later" line expires on its own. Neither blocks
/// the terminal.
#[derive(Clone)]
struct ConfigNotice {
    text: String,
    until: Option<Instant>,
}

/// The notice that a pane's logging started goes with the pane.
fn drop_log_notice(notice: &mut Option<ConfigNotice>, session: &Session) {
    let Some(path) = session.log_path() else {
        return;
    };
    let path = path.display().to_string();
    if notice.as_ref().is_some_and(|n| n.text.ends_with(&path)) {
        *notice = None;
    }
}

impl From<accesskit_winit::Event> for UserEvent {
    fn from(event: accesskit_winit::Event) -> Self {
        UserEvent::AccessKit(event)
    }
}

/// The link under the pointer. Stable while the pointer stays inside it,
/// so a hover does not rebuild the frame on every pixel.
#[derive(PartialEq, Eq)]
struct LinkHover {
    pane_id: u64,
    /// Viewport row. `-1` is the history line a smooth scroll has
    /// brought into the top of the pane.
    row: i32,
    start_col: usize,
    end_col: usize,
    target: link::StatusParts,
}

/// A Ctrl+click that was refused, or a confirm card waiting for Enter.
/// Esc dismisses either. Enter runs `confirm` when it is set. A refusal
/// leaves it empty so Enter cannot launch the target. The variant is the
/// action: Enter does not guess from the text.
struct BlockedLink {
    reason: String,
    shown: String,
    confirm: Option<link::ConfirmOpen>,
    is_app_error: bool,
}

/// What a confirm card is holding, which decides where Enter sends it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    /// A clipboard paste (or a palette insert): goes where a paste goes,
    /// broadcast panes included.
    Paste,
    /// A dropped path, quoted for the focused pane's shell: that pane only
    /// (R-01) — another pane's shell would parse the quoting differently.
    Drop,
    /// A plugin action's command (BAYAN-007): the focused pane only,
    /// unbracketed, so a trailing CR still runs it.
    Command,
    /// config.lua or an executable plugin, approved by content hash.
    /// Enter does not type the source into the shell.
    ApproveLua,
    /// One explicit clipboard read, never pasted or broadcast.
    ReadClipboard,
    /// A dropped SSH session: Enter respawns the same command, Esc closes
    /// the dead pane. `text` holds the command line, never typed.
    Reconnect,
}

impl PendingKind {
    /// The question a card of this kind asks, on screen and to a screen
    /// reader. `None`: the paste card's own title.
    fn heading(self) -> Option<&'static str> {
        match self {
            Self::ApproveLua => Some(tr("تشغيل سكربت لوا؟", "Run this Lua script?")),
            Self::ReadClipboard => Some(tr("السماح بقراءة الحافظة؟", "Allow clipboard read?")),
            Self::Reconnect => Some(tr("إعادة الاتصال بـ SSH؟", "Reconnect SSH?")),
            _ => None,
        }
    }
}

/// Text held for the confirm card: the bytes to send, and why the card is up.
struct PendingPaste {
    kind: PendingKind,
    /// The pane the card was raised for (R-02). Enter sends nothing unless
    /// that pane is still the focused one: a card must never land in a
    /// different shell than the one it described.
    pane: Option<u64>,
    text: String,
    lines: usize,
    chars: usize,
    reason: String,
    /// Set when Enter approves a Lua file instead of typing `text`.
    lua: Option<lua_host::PendingScript>,
    /// Rows of a long approval card already scrolled off the top.
    scroll: usize,
    /// The last row of that card has been inside the window.
    saw_end: bool,
    /// Pre-send editing (Ctrl+E): the card owns every key and the text is
    /// editable until Enter sends it. Nothing reaches a pane without Enter.
    editing: bool,
}

impl PendingPaste {
    /// Only text the card will type is editable. A Lua approval or a
    /// clipboard-read consent is a decision, not a payload.
    fn editable(&self) -> bool {
        matches!(
            self.kind,
            PendingKind::Paste | PendingKind::Drop | PendingKind::Command
        )
    }

    /// Append typed or IME-committed text. Control characters are dropped
    /// (the search field's rule) so an edit cannot smuggle an escape
    /// sequence past the card's preview; newlines and tabs stay.
    fn edit_push(&mut self, text: &str) {
        self.text.extend(
            text.chars()
                .filter(|c| !c.is_control() || *c == '\n' || *c == '\t'),
        );
        self.refresh_counts();
    }

    fn edit_backspace(&mut self) {
        self.text.pop();
        self.refresh_counts();
    }

    fn refresh_counts(&mut self) {
        self.lines = self.text.lines().count().max(1);
        self.chars = self.text.chars().count();
    }
}

/// One terminal pane (a tab holds one or more).
/// The focused pane index after pane `removed` leaves a tab that keeps
/// `remaining` panes (Phase C3b): a focus past the removal shifts down one;
/// the removed pane's own focus falls to the nearest surviving pane.
fn focused_after_remove(focused: usize, removed: usize, remaining: usize) -> usize {
    if remaining == 0 {
        return 0;
    }
    if focused > removed {
        focused - 1
    } else if focused == removed {
        removed.min(remaining - 1)
    } else {
        focused
    }
}

struct Pane {
    id: u64,
    session: Session,
    /// The frame photograph: filled once per redraw, read by every consumer
    /// in that frame without locks. Retained across frames; a refill, not a
    /// construction.
    frame: pane_frame::PaneFrame,
    /// A native selection change invalidates the visual ranges associated
    /// with that mouse drag, including after history moves or a resize.
    visual_selection: Option<(Selection, render::VisualSelection)>,
    /// the command line it was started with, so a restored session brings
    /// a Command Prompt tab back as Command Prompt
    command: String,
    /// the custom profile it was started with: a split of it starts the same,
    /// whichever tab it was moved into since
    profile: Option<shells::Shell>,
    /// when this pane last produced output — feeds the busy dot
    last_output: Option<Instant>,
    /// the program's OSC 9;4 progress report, until it clears it
    progress: Option<term::Progress>,
    /// what the program says it is doing (OSC 7501)
    status: Option<status::Summary>,
    /// captured compiler/linter diagnostics from new output, newest last
    issues: Vec<issues::Issue>,
    /// The cursor line is asking for a password (`passlock.rs`): the tab
    /// wears a lock badge and broadcast is suspended while this pane is
    /// focused, so a secret typed here never reaches another pane.
    pass_lock: bool,
    /// Keep the PC awake for a command of this pane (`awake.rs`).
    awake: awake::Wish,
    /// The program ended and the pane stayed, for the reason inside.
    ended: Option<Ended>,
    /// When the pane spawned: a minute of life resets the reconnect budget.
    born: Instant,
    /// Set when the ConPTY lives in the mux server. `armed` is cleared to
    /// detach: the session's kill hook then leaves the remote process running.
    mux: Option<MuxBind>,
}

/// Why a pane outlives its program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    /// The SSH connection failed: the reconnect card comes up when the pane
    /// has the focus.
    Reconnect,
    /// What it printed is still to be read: Enter or Esc closes it.
    Keep,
}

/// A program that fails this soon never got going. Closing its pane at once
/// would take the reason with it.
const FAILED_AT_ONCE: std::time::Duration = std::time::Duration::from_secs(3);

/// What a status change is worth telling the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatusNews {
    Nothing,
    /// A result to look at.
    Result,
    /// The program cannot go on without the user.
    Waiting,
}

/// A program that repeats its state, or rewords it, is not news.
fn status_news(before: Option<status::State>, after: Option<status::State>) -> StatusNews {
    use status::State;
    if before == after {
        return StatusNews::Nothing;
    }
    match after {
        Some(State::Blocked) => StatusNews::Waiting,
        Some(State::Done | State::Error) => StatusNews::Result,
        Some(State::Idle | State::Working) | None => StatusNews::Nothing,
    }
}

impl Pane {
    /// What closing it would end (`keep::running`).
    fn running(&self) -> Option<String> {
        let ends = self.session.closing_ends();
        keep::running(self.ended.is_some(), ends, &self.command)
    }

    fn work(&self) -> awake::Work {
        match self.session.work() {
            _ if self.ended.is_some() => awake::Work::Ended,
            awake::Work::Unknown if keep::is_program(&self.command) => awake::Work::Program,
            work => work,
        }
    }

    fn visual_selection(&self, native: Option<&Selection>) -> Option<&render::VisualSelection> {
        render::validated_visual(native, self.visual_selection.as_ref())
    }
}

struct MuxBind {
    id: u64,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Orientation {
    Row,    // side by side (Ctrl+Shift+E)
    Column, // stacked (Ctrl+Shift+O)
}

/// One tab: a set of panes and the split tree that lays them out.
struct Tab {
    panes: Vec<Pane>,
    /// where each pane goes: side-by-side and stacked splits, nested in any
    /// mix (`layout.rs`); leaves are indices into `panes`
    layout: layout::Node,
    focused: usize,
    /// cwd basename of the focused pane (falls back to a plain name)
    title: String,
    /// a name the user gave the tab; wins over `title` until cleared
    name: Option<String>,
    /// a background pane rang the bell: show the amber dot until visited
    attention: bool,
    /// typed keys and pastes go to every pane of this tab, not just the
    /// focused one (Ctrl+Shift+B)
    broadcast: bool,
    /// the focused pane fills the tab; the others keep their PTY size and
    /// are not drawn (Ctrl+Shift+Z)
    zoomed: bool,
    /// the group this tab belongs to (`groups.rs`); the tab bar shows
    /// only the active tab's group
    group: u32,
    /// The custom profile this tab was launched with, if any. Splits inherit
    /// its environment, and its colour/badge/icon dress the tab. `None` for a
    /// detected shell or a `--` command.
    profile: Option<shells::Shell>,
    /// the colour the user gave this tab, an index into [`menu::TAB_COLORS`]
    color: Option<u8>,
}

impl Tab {
    /// What the tab bar, the cockpit and a toast call this tab: the user's
    /// name when there is one, else the focused pane's folder. Broadcast
    /// is marked in the label so it can't be left on by accident.
    fn label(&self) -> String {
        let label = tab_label(
            self.name.as_deref().unwrap_or(&self.title),
            self.broadcast,
            self.panes.iter().any(|p| p.pass_lock),
            if self.zoomed {
                self.panes.len().saturating_sub(1)
            } else {
                0
            },
        );
        let label = tab_log_label(label, self.panes.iter().any(|pane| pane.session.logging()));
        let label = tab_awake_label(
            label,
            self.panes.iter().any(|p| p.awake != awake::Wish::Nothing),
        );
        tab_pause_label(
            label,
            self.panes.iter().any(|pane| pane.session.output_paused()),
        )
    }

    /// The tab's progress: its focused pane's, else any pane's — a
    /// background pane's Claude is still this tab's work.
    fn progress(&self) -> Option<term::Progress> {
        self.panes
            .get(self.focused)
            .and_then(|p| p.progress)
            .or_else(|| self.panes.iter().find_map(|p| p.progress))
            .or_else(|| {
                self.status()?.percent.map(|percent| term::Progress {
                    state: term::ProgressState::Normal,
                    percent,
                })
            })
    }

    /// The pane status that needs the user most, whichever pane has it.
    fn status(&self) -> Option<&status::Summary> {
        self.panes
            .iter()
            .filter_map(|p| p.status.as_ref())
            .max_by_key(|s| s.state)
    }

    /// The amber dot: something happened in the background, or a program is
    /// still waiting for an answer, which visiting the tab does not give it.
    /// What the focused pane runs, as the icon before the title.
    fn icon(&self) -> char {
        let Some(pane) = self.panes.get(self.focused) else {
            return icons::TERMINAL;
        };
        let claude = bidi::cmd_is_claude(&pane.frame.running_cmd);
        menu::tab_icon(&pane.command, claude)
    }

    fn wants_you(&self, now_active: bool) -> bool {
        self.attention
            || !now_active
                && self
                    .status()
                    .is_some_and(|s| s.state == status::State::Blocked)
    }

    fn busy(&self, now_active: bool) -> bool {
        !now_active
            && self.panes.iter().any(|p| {
                p.last_output
                    .is_some_and(|ts| ts.elapsed() < std::time::Duration::from_secs(2))
            })
    }
}

/// Pane rects with the focused pane zoomed: it gets the whole content
/// rect and every other pane an empty one. An empty rect is not drawn, is
/// not hit by the pointer, and is skipped by relayout, so a hidden pane
/// keeps its PTY size and its program never sees a resize to nothing.
fn zoom_rects(content: render::Rect, panes: usize, focused: usize) -> Vec<render::Rect> {
    (0..panes)
        .map(|i| {
            if i == focused {
                content
            } else {
                (content.0, content.1, 0, 0)
            }
        })
        .collect()
}

/// A rect that holds at least one cell's worth of pixels. Zoomed-away
/// panes have none.
fn rect_visible(rect: &render::Rect) -> bool {
    rect.2 > 0 && rect.3 > 0
}

/// `● ` while a pane's output is being written to a file: output can hold
/// secrets, so this may not go unseen.
fn tab_log_label(label: String, logging: bool) -> String {
    if logging {
        format!("● {label}")
    } else {
        label
    }
}

/// `☕ ` while a pane of the tab keeps the PC awake, or will from its next
/// command on.
fn tab_awake_label(label: String, awake: bool) -> String {
    if awake {
        format!("☕ {label}")
    } else {
        label
    }
}

fn tab_pause_label(label: String, paused: bool) -> String {
    if paused {
        format!("⏸ {label}")
    } else {
        label
    }
}

/// Seconds left before a running command reaches its configured visual
/// timeout. Zero means the deadline has passed; the process is never killed.
fn command_timeout_remaining(started: Instant, now: Instant, timeout_secs: u64) -> u64 {
    timeout_secs.saturating_sub(now.saturating_duration_since(started).as_secs())
}

/// A tab's label: `🔒 ` while a pane is at a password prompt, `» ` while
/// broadcasting, and ` +N` while zoomed, N being the panes the zoom hides.
/// Each state changes where keys go or what is on screen, so none may be
/// invisible.
fn tab_label(base: &str, broadcast: bool, locked: bool, hidden: usize) -> String {
    let mut label = String::new();
    if locked {
        label.push_str("🔒 ");
    }
    if broadcast {
        label.push_str("» ");
    }
    label.push_str(base);
    if hidden > 0 {
        label.push_str(&format!(" +{hidden}"));
    }
    label
}

/// The shell program name for a "shell" tab title: the command's first
/// token, basename without its extension (`powershell.exe -NoLogo` →
/// `powershell`, `/bin/bash` → `bash`).
fn shell_program_name(command: &str) -> String {
    let first = command.split_whitespace().next().unwrap_or(command);
    let base = first.rsplit(['\\', '/']).next().unwrap_or(first);
    // `get`: the command is the user's, and four bytes from its end can be in
    // the middle of a letter
    let cut = base.len().saturating_sub(4);
    let exe = cut > 0
        && base
            .get(cut..)
            .is_some_and(|end| end.eq_ignore_ascii_case(".exe"));
    if exe { &base[..cut] } else { base }.to_string()
}

/// The copy-mode hint in the top right corner. A search has the corner while
/// it is open, copy mode or not.
fn copy_mode_text(on: bool, recording: Option<char>) -> Option<String> {
    on.then(|| {
        let mut t = copymode::hint().to_string();
        if let Some(reg) = recording {
            t.push_str(&format!("  ● rec {reg}"));
        }
        t
    })
}

/// Which panes besides the focused one hear typed input. Broadcast with a
/// single pane is nothing extra. A password lock on the focused pane
/// suspends broadcast entirely: a secret typed here goes nowhere else.
fn broadcast_targets(on: bool, locked: bool, panes: usize, focused: usize) -> Vec<usize> {
    if !on || locked {
        return Vec::new();
    }
    (0..panes).filter(|&i| i != focused).collect()
}

/// Global rows `[start, end)` to the grid lines of their first and last
/// row, for the current history size. Rows already pushed out of the
/// scrollback are dropped from the top; nothing left is `None`.
pub(crate) fn output_lines(
    start: u64,
    end: u64,
    evicted: u64,
    history: u64,
    screen_lines: usize,
) -> Option<(i32, i32)> {
    let to_line = |abs: u64| abs as i64 - evicted as i64 - history as i64;
    let first = to_line(start).max(-(history as i64));
    let last = to_line(end.checked_sub(1)?).min(screen_lines as i64 - 1);
    (end > start && first <= last).then_some((first as i32, last as i32))
}

/// Longest tab name kept, in characters. The tab bar truncates further.
const TAB_NAME_MAX: usize = 40;

/// The name a user typed, made safe to draw: trimmed, without control
/// characters or bidi embeddings/overrides/isolates (a name must not be
/// able to reorder the tab bar around it), and capped. Empty is no name.
fn clean_tab_name(raw: &str) -> Option<String> {
    let kept: String = raw
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .take(TAB_NAME_MAX)
        .collect();
    let name = kept.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Top-level axis and weights of a tree, for the one-axis fallback and for
/// readers that predate the nested `layout` field. A leaf has no split.
fn saved_split(layout: &layout::Node) -> (u8, Vec<f32>) {
    match layout {
        layout::Node::Split { axis, weights, .. } => {
            let orientation = u8::from(*axis == Orientation::Column);
            (orientation, weights.clone())
        }
        layout::Node::Leaf(_) => (0, Vec::new()),
    }
}

/// A saved tab's layout for the `n` panes that actually came back: its tree
/// when it holds exactly those panes, else the old one-axis form (files from
/// before nested splits, or a tab where a pane failed to respawn).
fn restored_layout(st: &SavedTab, n: usize) -> layout::Node {
    match &st.layout {
        Some(tree) if tree.valid_for(n) => tree.clone(),
        _ => {
            let axis = if st.orientation == 1 {
                Orientation::Column
            } else {
                Orientation::Row
            };
            layout::Node::flat(axis, &st.weights, n)
        }
    }
}

/// How a saved tab may attach after its first shell is spawned.
///
/// `apply` is false when that shell never started: the extra directories,
/// the layout, the focus and the name stay with the saved tab and are not
/// written onto whichever tab happens to be last (N-05). `extra` is how
/// many further panes may be spawned without passing `MAX_PANES_PER_TAB`.
struct RestoredTabPlan {
    extra: usize,
    apply: bool,
}

fn plan_restored_tab(
    first_shell_started: bool,
    panes_now: usize,
    extra_cwds: usize,
) -> RestoredTabPlan {
    if !first_shell_started {
        return RestoredTabPlan {
            extra: 0,
            apply: false,
        };
    }
    RestoredTabPlan {
        extra: extra_cwds.min(MAX_PANES_PER_TAB.saturating_sub(panes_now)),
        apply: true,
    }
}

/// What survives a restart: every tab's FULL layout — each pane's cwd, the
/// split axis and weights, and which pane was focused.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct SavedTab {
    cwds: Vec<Option<String>>,
    #[serde(default)]
    weights: Vec<f32>,
    /// 0 = Row (side by side), 1 = Column (stacked)
    #[serde(default)]
    orientation: u8,
    #[serde(default)]
    focused: usize,
    /// the split tree; absent in files from before nested splits, which
    /// restore from `orientation` + `weights` as one row or column
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layout: Option<layout::Node>,
    /// the user's tab name; absent in files from before M38
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// index into `SavedState::groups`; absent (0, the first group) in
    /// files from before tab groups
    #[serde(default, skip_serializing_if = "is_zero")]
    group: usize,
    /// the colour given to the tab, an index into [`menu::TAB_COLORS`]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<u8>,
    /// each pane's shell, beside `cwds`; `None` is the default shell (so a
    /// changed default applies). Absent in files from before this field.
    /// Only `shells::is_restorable` commands are started again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    shells: Vec<Option<String>>,
}

/// A closed tab, for [`App::reopen_tab`].
struct ClosedTab {
    saved: SavedTab,
    /// its group, which closing its last tab took away: ids are not given
    /// twice while the window lives
    group: u32,
    group_name: Option<String>,
    /// the custom profile each pane was started with, for its environment
    profiles: Vec<Option<shells::Shell>>,
}

impl ClosedTab {
    /// Does every pane get back the shell it had, not the default instead?
    fn comes_back_whole(&self, default: &str, installed: &[shells::Shell]) -> bool {
        self.saved
            .shells
            .iter()
            .flatten()
            .all(|c| c == default || shells::is_restorable(c, installed))
    }
}

/// How many closed tabs are kept.
const MAX_CLOSED_TABS: usize = 10;

fn remember_closed_tab(kept: &mut Vec<ClosedTab>, closed: ClosedTab) {
    if kept.len() == MAX_CLOSED_TABS {
        kept.remove(0);
    }
    kept.push(closed);
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct SavedState {
    tabs: Vec<SavedTab>,
    active: usize,
    /// each group's name (None: numbered), in order; empty in files from
    /// before tab groups, which restore as one group
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    groups: Vec<Option<String>>,
    /// where the window was, so it comes back there (WezTerm's most-asked
    /// small thing). Physical pixels; absent in files from before M34.
    #[serde(default)]
    window: Option<WindowGeom>,
    /// which window wrote this entry; absent in files from before several
    /// windows shared one
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window_id: Option<String>,
    /// the entries of the other windows, see `session_file.rs`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    others: Vec<SavedState>,
}

/// The window's last NON-maximized rectangle plus whether it was maximized —
/// so restoring a maximized window also knows where "restore down" goes.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct WindowGeom {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    #[serde(default)]
    maximized: bool,
    /// The monitor scale the rectangle was saved at; 0 in files from before
    /// this field, which are restored unscaled (physical pixels as written).
    #[serde(default)]
    scale: f32,
}

/// A saved rectangle is worth restoring only if enough of it lands on a
/// monitor that is still connected: a window last seen on an unplugged
/// second screen must not come back off-screen with no way to grab it.
/// `monitors` are (x, y, w, h) in physical pixels.
fn geometry_on_screen(g: WindowGeom, monitors: &[(i32, i32, u32, u32)]) -> bool {
    const NEED: i64 = 120; // px of the window's top strip that must be reachable
    if g.w < 200 || g.h < 120 {
        return false;
    }
    let (gx0, gy0) = (g.x as i64, g.y as i64);
    let (gx1, gy1) = (gx0 + g.w as i64, gy0 + 64); // the title strip, where you grab it
    monitors.iter().any(|&(mx, my, mw, mh)| {
        let (mx0, my0, mx1, my1) = (
            mx as i64,
            my as i64,
            mx as i64 + mw as i64,
            my as i64 + mh as i64,
        );
        let ox = gx1.min(mx1) - gx0.max(mx0);
        let oy = gy1.min(my1) - gy0.max(my0);
        ox >= NEED && oy >= 32
    })
}

/// Make a saved rectangle safe on TODAY's monitors: rescale it when the DPI
/// changed since it was saved, clamp its size to the work area that holds
/// its title strip, and reposition onto the primary work area when no
/// monitor holds it any more. `work` rects are physical-pixel work areas
/// (taskbar excluded), primary first. Pure, so the rules are unit-tested.
fn clamp_geometry(g: WindowGeom, work: &[(i32, i32, u32, u32)], scale: f32) -> WindowGeom {
    let mut g = g;
    if g.scale > 0.0 && scale > 0.0 && (g.scale - scale).abs() > f32::EPSILON {
        g.w = ((g.w as f32) * scale / g.scale).round().max(200.0) as u32;
        g.h = ((g.h as f32) * scale / g.scale).round().max(120.0) as u32;
    }
    g.scale = scale;
    let Some(&(wx, wy, ww, wh)) = work
        .iter()
        .find(|&&(mx, my, mw, mh)| geometry_on_screen(g, &[(mx, my, mw, mh)]))
        .or_else(|| work.first())
    else {
        return g;
    };
    let (wx, wy, ww, wh) = (wx as i64, wy as i64, ww as i64, wh as i64);
    g.w = (g.w as i64).clamp(200, ww) as u32;
    g.h = (g.h as i64).clamp(120, wh) as u32;
    g.x = (g.x as i64).clamp(wx, (wx + ww - g.w as i64).max(wx)) as i32;
    g.y = (g.y as i64).clamp(wy, (wy + wh - g.h as i64).max(wy)) as i32;
    g
}

/// The work area (taskbar excluded) of each monitor rectangle, primary
/// first, in the same order winit enumerated them. One documented Win32
/// round trip per monitor; elsewhere the full monitor rect is the work area.
fn monitor_work_areas(monitors: &[(i32, i32, u32, u32)]) -> Vec<(i32, i32, u32, u32)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        monitors
            .iter()
            .map(|&(x, y, w, h)| {
                let center = windows_sys::Win32::Foundation::POINT {
                    x: x + (w / 2) as i32,
                    y: y + (h / 2) as i32,
                };
                // SAFETY: `center` is a value; the handle is only read by
                // GetMonitorInfoW below and never closed (monitor handles
                // are not owned by the caller).
                let mon = unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST) };
                // SAFETY: MONITORINFO is a plain Win32 struct of integers
                // and RECTs; all-zero is a valid initial value and cbSize is
                // set before the only read of it.
                let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                // SAFETY: `info` is a zeroed MONITORINFO with cbSize set, the
                // layout GetMonitorInfoW writes; `mon` came from the system.
                let ok = unsafe { GetMonitorInfoW(mon, &mut info) };
                if ok == 0 {
                    return (x, y, w, h);
                }
                let r = info.rcWork;
                (
                    r.left,
                    r.top,
                    (r.right - r.left).max(0) as u32,
                    (r.bottom - r.top).max(0) as u32,
                )
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        monitors.to_vec()
    }
}

/// Phase 4d: the live monitor rectangles (screen coords), for clamping a
/// popup to the work area it opens on. One EnumDisplayMonitors walk.
fn live_monitor_rects() -> Vec<(i32, i32, u32, u32)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
        unsafe extern "system" fn collect(
            mon: HMONITOR,
            _hdc: HDC,
            _rect: *mut RECT,
            data: isize,
        ) -> windows_sys::core::BOOL {
            use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
            // SAFETY: `data` points at the Vec below, alive for the whole
            // walk; `mon` is a system handle only read by GetMonitorInfoW;
            // MONITORINFO is a plain integer/RECT struct, zeroed with
            // cbSize set before the only read.
            unsafe {
                let out = &mut *(data as *mut Vec<(i32, i32, u32, u32)>);
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(mon, &mut info) != 0 {
                    let r = info.rcMonitor;
                    out.push((
                        r.left,
                        r.top,
                        (r.right - r.left).max(0) as u32,
                        (r.bottom - r.top).max(0) as u32,
                    ));
                }
            }
            1
        }
        let mut out: Vec<(i32, i32, u32, u32)> = Vec::new();
        // SAFETY: a null hdc/clip enumerates every display monitor; `out`
        // lives until the call returns and is only touched by `collect`.
        unsafe {
            EnumDisplayMonitors(
                std::ptr::null_mut(),
                std::ptr::null(),
                Some(collect),
                &mut out as *mut _ as isize,
            );
        }
        out
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Phase 4d: keep the whole menu card inside the monitor WORK area that
/// holds the window, in window-local coordinates. `work` rects are screen
/// coords. Falls back to the window edge when no work area intersects it.
/// Pure, so a negative-origin monitor is unit-tested.
fn clamp_menu_to_work(
    at: (f64, f64),
    menu: (i32, i32),
    win_pos: (i32, i32),
    win_size: (u32, u32),
    work: &[(i32, i32, u32, u32)],
) -> (f64, f64) {
    let (mw, mh) = (menu.0 as i64, menu.1 as i64);
    let (wx, wy) = (win_pos.0 as i64, win_pos.1 as i64);
    let (ww, wh) = (win_size.0 as i64, win_size.1 as i64);
    let cx = wx + ww / 2;
    let cy = wy + wh / 2;
    let holder = work
        .iter()
        .find(|&&(x, y, w, h)| {
            cx >= x as i64 && cx < x as i64 + w as i64 && cy >= y as i64 && cy < y as i64 + h as i64
        })
        .or_else(|| {
            work.iter().find(|&&(x, y, w, h)| {
                (x as i64) < wx + ww
                    && wx < x as i64 + w as i64
                    && (y as i64) < wy + wh
                    && wy < y as i64 + h as i64
            })
        });
    let (lx, ly, lw, lh) = match holder {
        Some(&(x, y, w, h)) => {
            let x0 = (x as i64).max(wx);
            let y0 = (y as i64).max(wy);
            let x1 = (x as i64 + w as i64).min(wx + ww);
            let y1 = (y as i64 + h as i64).min(wy + wh);
            (x0 - wx, y0 - wy, (x1 - x0).max(0), (y1 - y0).max(0))
        }
        None => (0, 0, ww, wh),
    };
    let max_x = (lw - mw).max(0);
    let max_y = (lh - mh).max(0);
    (
        (at.0 as i64).clamp(lx, lx + max_x) as f64,
        (at.1 as i64).clamp(ly, ly + max_y) as f64,
    )
}

/// A corrupt session file must not take the app down: back it up beside
/// itself (`session.json.bad`) and start clean, with one non-blocking
/// notice. `None` when the file is absent or parses.
fn quarantine_corrupt_session() -> Option<String> {
    let path = state_path()?;
    persist::set_aside_unless(&path, |text| parse_state(text).is_some())?;
    Some(
        tr(
            "ملف الجلسة تالف؛ حُفظت نسخة احتياطية وفُتحت نافذة جديدة",
            "Session file was corrupt; backed up and started fresh",
        )
        .to_string(),
    )
}

/// Read and parse ~/.bayan/session.json (None when absent or corrupt).
fn load_saved_state() -> Option<SavedState> {
    read_state(&state_path()?)
}

fn read_state(path: &std::path::Path) -> Option<SavedState> {
    parse_state(persist::text(&std::fs::read(path).ok()?)?)
}

/// The pre-M9 file format (one cwd per tab) — read it rather than dropping
/// the user's layout on upgrade.
#[derive(serde::Deserialize)]
struct LegacyState {
    tabs: Vec<Option<String>>,
    active: usize,
}

fn parse_state(json: &str) -> Option<SavedState> {
    if let Ok(s) = serde_json::from_str::<SavedState>(json) {
        return Some(s);
    }
    let legacy: LegacyState = serde_json::from_str(json).ok()?;
    Some(SavedState {
        tabs: legacy
            .tabs
            .into_iter()
            .map(|cwd| SavedTab {
                cwds: vec![cwd],
                weights: vec![1.0],
                orientation: 0,
                focused: 0,
                layout: None,
                name: None,
                group: 0,
                color: None,
                shells: Vec::new(),
            })
            .collect(),
        active: legacy.active,
        groups: Vec::new(),
        window: None,
        window_id: None,
        others: Vec::new(),
    })
}

/// Each pane's shell for session.json: `None` where it is the default, and
/// an empty list when every pane is, so an ordinary session file does not
/// change shape.
fn saved_shells<'a>(commands: impl Iterator<Item = &'a str>, default: &str) -> Vec<Option<String>> {
    let v: Vec<Option<String>> = commands
        .map(|c| (c != default).then(|| c.to_string()))
        .collect();
    if v.iter().all(Option::is_none) {
        Vec::new()
    } else {
        v
    }
}

/// The shell a restored pane starts with: its saved one if `detect` could
/// have offered it, otherwise the default.
fn restored_shell(saved: Option<String>, default: &str, installed: &[shells::Shell]) -> String {
    saved
        .filter(|c| shells::is_restorable(c, installed))
        .unwrap_or_else(|| default.to_string())
}

/// The welcome line is for the first window a person opens: not a later one,
/// not an elevated one, not a window opened to run one command, and not a
/// measured run, whose idle window must present nothing.
fn shows_welcome(used_before: bool, elevated: bool, command: bool, measured: bool) -> bool {
    !(used_before || elevated || command || measured)
}

fn state_path() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    if let Some(path) = SESSION_FILE.with(|slot| slot.borrow().clone()) {
        return Some(path);
    }
    // a test that names no file has none: never the user's own
    if cfg!(test) {
        return None;
    }
    Some(config::bayan_dir().join("session.json"))
}

#[cfg(not(test))]
fn frecency_path() -> Option<std::path::PathBuf> {
    Some(config::bayan_dir().join("frecency.json"))
}

#[cfg(not(test))]
fn layouts_path() -> Option<std::path::PathBuf> {
    Some(config::bayan_dir().join("layouts.json"))
}

#[cfg(not(test))]
fn save_layouts(list: &[layouts::Layout]) {
    let Some(path) = layouts_path() else {
        return;
    };
    if let Some(dir) = path.parent() {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
    }
    let _ = layouts::save(&path, list);
}

#[cfg(test)]
fn save_layouts(_list: &[layouts::Layout]) {}

#[cfg(not(test))]
fn load_frecency() -> frecency::Frecency {
    let Some(path) = frecency_path() else {
        return frecency::Frecency::default();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return frecency::Frecency::default();
    };
    let mut table: frecency::Frecency = serde_json::from_str(&text).unwrap_or_default();
    // A deleted project should not sit at the top forever. The check is
    // local: the table only stores directories this machine reported.
    table.retain_existing(|path| std::path::Path::new(path).is_dir());
    table
}

#[cfg(not(test))]
fn save_frecency(table: &frecency::Frecency) {
    let Some(path) = frecency_path() else {
        return;
    };
    // another window may have saved its own folders since this one started
    let mut table = table.clone();
    if let Some(saved) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
    {
        table.merge(saved, unix_now());
    }
    let Ok(bytes) = serde_json::to_vec_pretty(&table) else {
        return;
    };
    if let Some(dir) = path.parent() {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
    }
    let _ = persist::write(&path, &bytes);
}

#[cfg(not(test))]
fn paste_history_path() -> Option<std::path::PathBuf> {
    Some(config::bayan_dir().join("paste_history.json"))
}

/// Memory-only unless the config explicitly persists it. An elevated
/// window never loads the file: its pastes must not leak into the next
/// normal launch's history.
#[cfg(not(test))]
fn load_paste_history(config: &config::UserConfig, elevated: bool) -> paste::History {
    if elevated || !config.paste_history_persistent() {
        return paste::History::default();
    }
    let Some(path) = paste_history_path() else {
        return paste::History::default();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return paste::History::default();
    };
    let entries: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
    paste::History::from_entries(entries)
}

#[cfg(not(test))]
fn save_paste_history(config: &config::UserConfig, history: &paste::History) {
    if !config.paste_history_persistent() {
        return;
    }
    let Some(path) = paste_history_path() else {
        return;
    };
    // another window may have written its own since this one started
    let mut all = history.clone();
    if let Some(saved) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
    {
        all.add_older(saved);
    }
    let Ok(bytes) = serde_json::to_vec_pretty(&all.into_entries()) else {
        return;
    };
    if let Some(dir) = path.parent() {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
    }
    let _ = persist::write(&path, &bytes);
}

/// Seconds since the Unix epoch, saturating at zero. Frecency only needs a
/// monotonic wall clock; a pre-1970 clock is not worth a panic.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
std::thread_local! {
    static SESSION_FILE: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Multi-click detection: 1 = simple, 2 = word (semantic), 3 = line.
struct ClickTracker {
    last: Option<(Instant, (i32, usize))>,
    count: u8,
}

impl ClickTracker {
    fn new() -> Self {
        Self {
            last: None,
            count: 0,
        }
    }

    fn click(&mut self, now: Instant, cell: (i32, usize)) -> u8 {
        const DOUBLE_MS: u128 = 400;
        self.count = match self.last {
            Some((t, c)) if now.duration_since(t).as_millis() <= DOUBLE_MS && c == cell => {
                if self.count >= 3 {
                    1
                } else {
                    self.count + 1
                }
            }
            _ => 1,
        };
        self.last = Some((now, cell));
        self.count
    }
}

#[derive(Default)]
struct SearchState {
    query: String,
    regex: bool,
    hl: Option<Match>,
    /// A seeded selection searches the exact source cells while the field
    /// shows readable logical Arabic. Editing returns to ordinary search.
    selected_needle: Option<String>,
    status: SearchStatus,
}

impl SearchState {
    fn push(&mut self, text: &str) {
        self.status = SearchStatus::Idle;
        let room = 4096usize.saturating_sub(self.query.chars().count());
        self.query
            .extend(text.chars().filter(|c| !c.is_control()).take(room));
        self.hl = None;
        self.selected_needle = None;
    }
    fn from_selection(text: Option<&str>, claude: bool) -> Self {
        let query = selection_search_query(text, claude);
        let selected_needle = (!query.is_empty()).then(|| text.unwrap_or_default().to_string());
        Self {
            query,
            hl: None,
            selected_needle,
            regex: false,
            status: SearchStatus::Idle,
        }
    }
}

fn selection_search_query(text: Option<&str>, claude: bool) -> String {
    let Some(text) = text else {
        return String::new();
    };
    if text.chars().any(char::is_control) || text.chars().count() > 256 {
        return String::new();
    }
    if claude {
        bidi::restore_block(text)
    } else {
        text.to_string()
    }
}

fn keyboard_zoom(
    key: winit::keyboard::PhysicalKey,
    ctrl: bool,
    alt: bool,
    shift: bool,
) -> Option<i32> {
    use winit::keyboard::{KeyCode, PhysicalKey};
    if !ctrl || alt {
        return None;
    }
    match key {
        PhysicalKey::Code(KeyCode::Equal | KeyCode::NumpadAdd) => Some(1),
        PhysicalKey::Code(KeyCode::Minus) if !shift => Some(-1),
        PhysicalKey::Code(KeyCode::NumpadSubtract) => Some(-1),
        _ => None,
    }
}

/// One row of the command palette. Built-ins run through `perform_action`,
/// the same path a keybinding takes, so the palette can never drift from
/// what the shortcuts do.
#[derive(Clone, PartialEq, Eq)]
enum PaletteRow {
    Builtin(keybinds::Action),
    /// index into `plugins::registry().actions`
    Plugin(usize),
    Shell(String),
    /// Open Quickly: `(tab, pane)` in the session, found by title, command,
    /// running host, or working directory.
    QuickTab(usize, usize),
    /// Global scrollback hit: `(tab, pane, query, regex)`. Selecting it jumps
    /// to the pane and centers the match.
    GlobalHit(usize, usize, String, bool),
    /// open the lines the last command printed
    OpenOutputLines,
    /// keep the PC awake until this pane's command ends, or no longer
    KeepAwake,
    /// one of them, by its row in the whole history: choosing it goes there
    OutputLine(u64),
    /// copy those that hold this query
    CopyOutputLines(String),
    CopyText(String),
    InsertCommand(&'static str),
    /// one pinned command from config, inserted through the paste guard
    FavoriteCommand(String),
    /// a finished command from shell integration; inserted through the guard
    HistoryCommand(String),
    /// a frecency directory: open a fresh tab there
    OpenPath(String),
    /// a pinned profile token: opens a fresh tab with its name and colour
    PinnedTab(String),
    /// name the active tab; `None` gives it back its folder name
    RenameTab(Option<String>),
    /// show this group (at the tab it was last on)
    ShowGroup(u32),
    /// move the active tab into this group; `None` makes a new one
    MoveToGroup(Option<u32>),
    /// open the palette in rename-the-group mode
    OpenRenameGroup,
    /// give the active tab this colour of [`menu::TAB_COLORS`], or none
    TabColor(Option<u8>),
    /// copy the folder of the active tab
    CopyFolder,
    /// close the active tab, or tabs beside it
    CloseTabs(menu::Closing),
    /// open this menu beside the row
    Sub(menu::Sub),
    /// wear this theme; shown live while the row is selected
    Theme(ThemePick),
    /// name the active group; `None` gives it back its number
    RenameGroup(Option<String>),
    /// open the SSH host list
    OpenSsh,
    /// one host from that list (the token ssh receives after `--`)
    SshHost(String),
    /// open the SSH identity-file list (`ssh -i`)
    OpenSshIdentity,
    /// one identity from that list; `Default` is the agent / config default
    SshIdentity(ssh::IdentityChoice),
    /// `None` opens the add-host input; `Some(token)` saves that host and
    /// connects. The empty SSH list and the add-host list both use it.
    SshNewHost(Option<String>),
    /// create `~/.ssh/config` if needed, then open it in the editor
    OpenSshConfig,
    /// open Bayan's `config.json`, where `ssh_hosts` also lives
    OpenSshHostsConfig,
    /// detach the focused mux session
    DetachSession,
    /// list sessions the server is still running
    OpenDetached,
    /// bring a detached session back into a tab
    Reattach(u64),
    /// end a detached session
    KillSession(u64),
    /// open the saved-snippet list
    OpenSnippets,
    /// insert this snippet's text into the focused pane (via the paste guard)
    Snippet(String),
    /// open the telnet input (`host` or `host:port`)
    OpenTelnet,
    /// connect the telnet bridge to this `host:port` token
    TelnetConnect(String),
    /// open the port-forward manager
    OpenForwards,
    /// start or stop the forward at this config index
    ForwardToggle(usize),
    /// open the SFTP host picker (from the SSH menu)
    OpenSftp,
    /// browse this host's files over SFTP
    SftpHost(String),
    /// enter this remote directory
    SftpDir(String),
    /// download this remote file into the focused pane's folder
    SftpFile(String),
    /// the parent directory
    SftpUp,
    /// re-list the current remote directory
    SftpRefresh,
    /// open the upload input (the query is a local path)
    SftpUpload,
    /// upload this local path under its basename
    SftpUploadPath(String),
    /// a status line while a batch runs; selecting it does nothing
    SftpStatus(String),
    /// open this window's paste history
    OpenPasteHistory,
    /// re-insert a remembered clipboard entry (via the paste guard)
    PasteHistoryEntry(String),
    /// open the paste-transform list (Base64, shell quoting, JSON)
    OpenPasteTransform,
    /// apply this transform to the clipboard; the result waits on the card
    PasteTransform(paste::Transform),
    /// open the workspace project-search mode
    OpenProjectSearch,
    /// a project-search hit: open this absolute `path:line:col` in the editor
    /// through the existing link route
    ProjectHit {
        path: String,
        line: u32,
        col: u32,
    },
    /// a captured build issue with a location: open it through the same link
    /// route, joined to the pane's folder when the location is relative
    IssueJump(String),
    /// open the named-layout list
    OpenLayouts,
    /// open the file that remembers this window's tabs
    OpenSessionFile,
    /// the context menu's last row before Close: the whole command list
    MoreCommands,
    /// spawn a new tab with this saved arrangement
    LayoutApply(String),
    /// forget this saved arrangement
    LayoutDelete(String),
    /// name the current tab's arrangement (the query is the name)
    LayoutSaveAs(String),
    /// open the save-layout input
    OpenSaveLayout,
    /// write this in place of the misspelled word that was right-clicked
    SpellFix(String),
    /// the right-clicked word is right: add it to the Windows dictionary
    SpellLearn(String),
    /// turn the English spell check on or off
    SpellToggle,
    /// turn command suggestions and their history on or off
    SuggestToggle,
    /// turn Tab completion of commands in cmd on or off
    CompleteToggle,
    /// turn the Git branch beside cmd's prompt on or off
    BranchToggle,
    /// put this earlier command in place of the one being typed
    Recall(String),
    /// save this alias to config.json; an empty value removes it
    SetAlias(String, String),
    /// Phase 4a: a group divider. Never selectable, never run; arrow
    /// navigation and hit-testing skip it, and a query drops it.
    Separator,
}

/// What a theme row stands for: Windows' own choice or one side of it, or a
/// scheme by its place in [`render::gallery`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ThemePick {
    Mode(theme::ThemeChoice),
    Named(usize),
}

/// Every scheme's row, the current one marked.
fn theme_rows(current: Option<usize>, prefix: &str) -> Vec<(PaletteRow, String)> {
    let plugins = plugins::registry().themes.iter().map(|t| t.name.as_str());
    let names = render::THEMES.iter().map(|t| t.label()).chain(plugins);
    names
        .enumerate()
        .map(|(i, name)| {
            let mark = if current == Some(i) { " ✓" } else { "" };
            (
                PaletteRow::Theme(ThemePick::Named(i)),
                format!("{prefix}{}{mark}", chrome_text(render::theme_label(name))),
            )
        })
        .collect()
}

/// The palette rows that open another list or a file. Their names are fixed,
/// so a search matches them in every language.
const LIST_ROWS: [PaletteRow; 16] = [
    PaletteRow::OpenSsh,
    PaletteRow::OpenSftp,
    PaletteRow::OpenForwards,
    PaletteRow::OpenSnippets,
    PaletteRow::OpenPasteHistory,
    PaletteRow::OpenOutputLines,
    PaletteRow::KeepAwake,
    PaletteRow::OpenPasteTransform,
    PaletteRow::OpenProjectSearch,
    PaletteRow::OpenLayouts,
    PaletteRow::OpenTelnet,
    PaletteRow::OpenSessionFile,
    PaletteRow::SpellToggle,
    PaletteRow::SuggestToggle,
    PaletteRow::CompleteToggle,
    PaletteRow::BranchToggle,
];

fn list_row_label(row: &PaletteRow, lang: lang::Lang) -> Option<&'static str> {
    use lang::pick;
    Some(match row {
        PaletteRow::OpenSsh => pick(lang, "فتح SSH", "Open SSH"),
        PaletteRow::OpenSftp => pick(lang, "تصفح الملفات (SFTP)", "Browse files (SFTP)"),
        PaletteRow::OpenForwards => pick(lang, "تحويلات المنافذ", "Port forwards"),
        PaletteRow::OpenSnippets => pick(lang, "قصاصات", "Snippets"),
        PaletteRow::OpenPasteHistory => pick(lang, "سجل اللصق", "Paste history"),
        PaletteRow::OpenOutputLines => pick(lang, "بحث في ناتج آخر أمر", "Search the last output"),
        PaletteRow::KeepAwake => pick(
            lang,
            "إبقاء الجهاز مستيقظًا حتى ينتهي الأمر",
            "Keep the PC awake until the command ends",
        ),
        PaletteRow::OpenPasteTransform => pick(lang, "تحويل اللصق", "Paste transform"),
        PaletteRow::OpenProjectSearch => pick(lang, "بحث في ملفات المشروع", "Search project files"),
        PaletteRow::OpenLayouts => pick(lang, "التخطيطات المحفوظة", "Saved layouts"),
        PaletteRow::OpenTelnet => pick(lang, "اتصال Telnet…", "Telnet connect…"),
        PaletteRow::OpenSessionFile => pick(lang, "فتح ملف الجلسة", "Open the session file"),
        PaletteRow::SpellToggle => pick(
            lang,
            "تشغيل التدقيق الإملائي للإنجليزية أو إيقافه",
            "Turn English spell check on or off",
        ),
        PaletteRow::SuggestToggle => pick(
            lang,
            "تشغيل اقتراحات الأوامر أو إيقافها",
            "Turn command suggestions on or off",
        ),
        PaletteRow::CompleteToggle => pick(
            lang,
            "تشغيل إكمال الأوامر بزر Tab في cmd أو إيقافه",
            "Turn Tab completion of commands in cmd on or off",
        ),
        PaletteRow::BranchToggle => pick(
            lang,
            "إظهار فرع Git في cmd أو إخفاؤه",
            "Show or hide the Git branch in cmd",
        ),
        _ => return None,
    })
}

/// How long after a key its echo is on the screen, once output has come.
const ECHO: std::time::Duration = std::time::Duration::from_millis(40);
/// And when none comes at all.
const NO_ECHO: std::time::Duration = std::time::Duration::from_millis(500);

/// The most names one list of Tab shows.
const MAX_NAMES: usize = 2000;

struct TabWait {
    pane: u64,
    /// The last thing sent to the pane. Anything newer ends the wait.
    wrote: Instant,
    /// The line whose ref names were asked for. `None`: waiting for the echo.
    typed: Option<String>,
}

fn start_git_refs(
    proxy: &EventLoopProxy<UserEvent>,
) -> Option<std::sync::mpsc::Sender<git_refs::Ask>> {
    let proxy = proxy.clone();
    git_refs::start(move |reply| proxy.send_event(UserEvent::Git(reply)).is_ok())
}

/// `alias gs=git status` in the palette saves it, `alias` lists them, and
/// `alias gs=` takes one out. New tabs have them.
fn alias_rows(list: &aliases::Aliases, query: &str) -> Vec<(PaletteRow, String)> {
    let query = query.trim_start();
    if !query.starts_with("alias") {
        return Vec::new();
    }
    if let Some((name, value)) = aliases::parse(query) {
        let label = if value.is_empty() {
            if !list.contains_key(&name) {
                return Vec::new();
            }
            format!("{}: alias {name}", tr("حذف", "Delete"))
        } else {
            format!("alias {name}={} ⏎", chrome_text(&value))
        };
        return vec![(PaletteRow::SetAlias(name, value), label)];
    }
    // Enter on one of these writes it again, which changes nothing
    list.iter()
        .map(|(name, value)| {
            (
                PaletteRow::SetAlias(name.clone(), value.clone()),
                format!("alias {name}={}", chrome_text(value)),
            )
        })
        .collect()
}

/// The part of the command list a row belongs to, in the order they stand.
fn palette_section(row: &PaletteRow) -> usize {
    use keybinds::Action::*;
    match row {
        PaletteRow::Builtin(
            NewTab | ClosePane | SplitH | SplitV | RenameTab | ZoomPane | ArrangePanes | NewGroup
            | NextGroup | PrevGroup | DuplicateTab | MoveTabBack | MoveTabForward | QuickOpen
            | NewWindow | Fullscreen | SidePanel | FocusSidePanel | Cockpit | Broadcast,
        )
        | PaletteRow::PinnedTab(_)
        | PaletteRow::ShowGroup(_)
        | PaletteRow::MoveToGroup(_)
        | PaletteRow::OpenRenameGroup => 0,
        PaletteRow::Shell(_) => 2,
        PaletteRow::OpenPath(_) | PaletteRow::CopyText(_) => 3,
        PaletteRow::HistoryCommand(_) => 4,
        PaletteRow::Theme(_) => 5,
        _ => 1,
    }
}

/// The whole command list under a title for each part. What a search finds
/// has no titles: the best match comes first.
fn with_sections(rows: Vec<(PaletteRow, String)>) -> Vec<(PaletteRow, String)> {
    let titles = [
        tr("التبويبات", "Tabs"),
        tr("الأوامر", "Commands"),
        tr("صدفة", "Shell"),
        tr("الملفات", "Files"),
        tr("سجل", "History"),
        tr("السمة", "Theme"),
    ];
    let mut parts: [Vec<_>; 6] = Default::default();
    for row in rows {
        parts[palette_section(&row.0)].push(row);
    }
    let mut out = Vec::new();
    for (title, part) in titles.into_iter().zip(parts) {
        if !part.is_empty() {
            out.push((PaletteRow::Separator, title.to_string()));
            out.extend(part);
        }
    }
    out
}

/// The row a selection stands for: a title is never one, so the row after it.
fn chosen_row(rows: &[(PaletteRow, String)], sel: usize) -> usize {
    match rows.get(sel) {
        Some((PaletteRow::Separator, _)) => sel + 1,
        _ => sel,
    }
}

/// Does the palette's lowercase query find this row? By the label on screen,
/// and for Bayan's own rows by its name in any language: typing "settings"
/// into an Arabic interface has to find الإعدادات.
fn palette_row_matches(row: &PaletteRow, label: &str, q: &str) -> bool {
    if label.to_lowercase().contains(q) {
        return true;
    }
    match row {
        PaletteRow::Builtin(a) => lang::any_contains(|l| a.label_in(l), q),
        row => {
            list_row_label(row, lang::get()).is_some()
                && lang::any_contains(|l| list_row_label(row, l).unwrap_or_default(), q)
        }
    }
}

/// Rows of the right-click menu, most used first. Each one is a keymap
/// action, so a row does exactly what its shortcut does.
fn context_menu_rows(
    has_selection: bool,
    panes: usize,
    zoomed: bool,
    broadcast: bool,
    can_paste: bool,
) -> Vec<(PaletteRow, String)> {
    use keybinds::Action::*;
    let mut rows = Vec::new();
    let add = |rows: &mut Vec<(PaletteRow, String)>, a: keybinds::Action, label: &str| {
        rows.push((PaletteRow::Builtin(a), label.to_string()));
    };
    let sep = |rows: &mut Vec<(PaletteRow, String)>| {
        if !rows.is_empty() && !matches!(rows.last(), Some((PaletteRow::Separator, _))) {
            rows.push((PaletteRow::Separator, String::new()));
        }
    };
    // The first line, side by side: copy only with a selection, paste only
    // when the clipboard holds something it can paste.
    if has_selection {
        // short: it has a quarter of the menu's width
        add(&mut rows, Copy, tr("نسخ", "Copy"));
    }
    if can_paste {
        add(&mut rows, Paste, Paste.label());
    }
    add(&mut rows, Search, Search.label());
    add(&mut rows, SelectAll, SelectAll.label());
    sep(&mut rows);
    if has_selection {
        add(&mut rows, CopyClean, CopyClean.label());
    }
    // Panes / split
    sep(&mut rows);
    add(&mut rows, SplitH, SplitH.label());
    add(&mut rows, SplitV, SplitV.label());
    if panes > 1 {
        add(
            &mut rows,
            ZoomPane,
            if zoomed {
                tr("إلغاء تكبير اللوحة", "Unzoom pane")
            } else {
                ZoomPane.label()
            },
        );
        add(
            &mut rows,
            Broadcast,
            if broadcast {
                tr("إيقاف الكتابة في كل اللوحات", "Stop typing to all panes")
            } else {
                Broadcast.label()
            },
        );
    }
    // Tabs
    sep(&mut rows);
    add(&mut rows, NewTab, NewTab.label());
    let shells = tr("تبويب جديد بطرفية…", "New tab with shell…");
    let mut sub = |kind, label: &str| {
        // the arrow at the end of the row says there is more
        let label = label.trim_end_matches('…').to_string();
        rows.push((PaletteRow::Sub(kind), label));
    };
    sub(menu::Sub::Shells, shells);
    sub(menu::Sub::History, tr("سجل", "History"));
    sub(menu::Sub::Themes, tr("السمة", "Theme"));
    // Everything else is one row away, in the list that can be searched. The
    // menu carried up to 23 rows, and people could not find Paste in it.
    sep(&mut rows);
    rows.push((
        PaletteRow::MoreCommands,
        tr("أوامر أخرى…", "More commands…").to_string(),
    ));
    add(&mut rows, Settings, Settings.label());
    rows
}

/// The rows of the bar's menu button.
fn bar_menu_rows() -> Vec<(PaletteRow, String)> {
    use keybinds::Action::*;
    let action = |a: keybinds::Action| (PaletteRow::Builtin(a), a.label().to_string());
    let rule = || (PaletteRow::Separator, String::new());
    let sub = |kind, label: &str| {
        let label = label.trim_end_matches('…').to_string();
        (PaletteRow::Sub(kind), label)
    };
    vec![
        action(NewTab),
        sub(
            menu::Sub::Shells,
            tr("تبويب جديد بطرفية…", "New tab with shell…"),
        ),
        action(NewWindow),
        rule(),
        action(QuickOpen),
        action(Cockpit),
        action(SidePanel),
        rule(),
        sub(menu::Sub::Themes, tr("السمة", "Theme")),
        action(Settings),
        (
            PaletteRow::MoreCommands,
            tr("أوامر أخرى…", "More commands…").to_string(),
        ),
    ]
}

/// The shell menu's rows: every detected shell, in detection order
/// (PowerShell, PowerShell 7, cmd, Git Bash, each WSL distro), the default
/// for new tabs marked. Detection runs on a background thread at startup;
/// until it reports, the two shells every Windows has stand in.
fn shell_menu_rows(profiles: &[shells::Shell], default: &str) -> Vec<(PaletteRow, String)> {
    // `(label, token, is_default)`. A custom profile's token is its name, so
    // two profiles with the same command stay distinct rows; its `cwd`/`env`
    // ride along when the row is resolved again on selection.
    let listed: Vec<(String, String, bool)> = if profiles.is_empty() {
        [
            ("PowerShell", "powershell.exe"),
            ("Command Prompt", "cmd.exe"),
        ]
        .iter()
        .map(|(name, cmd)| (name.to_string(), cmd.to_string(), *cmd == default))
        .collect()
    } else {
        profiles
            .iter()
            .map(|s| {
                (
                    s.display_label(),
                    s.token(),
                    !s.custom && s.command == default,
                )
            })
            .collect()
    };
    let mut rows: Vec<_> = listed
        .into_iter()
        .map(|(name, command, is_default)| {
            let label = if is_default {
                format!("{name} · {}", tr("الافتراضية", "default"))
            } else {
                name
            };
            (PaletteRow::Shell(command), label)
        })
        .collect();
    rows.push((PaletteRow::OpenSsh, ssh::label_open().to_string()));
    rows
}

/// The label of the palette row that opens the identity picker: the chosen
/// key's file name, or the picker's own name when the default is in force.
fn ssh_identity_label(current: &ssh::IdentityChoice) -> String {
    match current
        .path()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
    {
        Some(name) => format!("{} — {name}", tr("هوية SSH", "SSH identity")),
        None => tr("هوية SSH…", "SSH identity…").to_string(),
    }
}

/// Rows of the identity picker: the agent / config default (clears the
/// selection), then every discovered key pair. The active choice is marked so
/// reopening the list shows what the next connection will use. With no key
/// pairs the default row explains where to put one, so the picker is never an
/// empty menu that traps a stale choice.
fn identity_menu_rows(
    items: Vec<ssh::IdentityItem>,
    current: &ssh::IdentityChoice,
) -> Vec<(PaletteRow, String)> {
    let mark = |selected: bool| {
        if selected {
            format!(" · {}", tr("الحالية", "current"))
        } else {
            String::new()
        }
    };
    let empty_hint = if items.is_empty() {
        format!(
            " · {}",
            tr("لا أزواج مفاتيح في ~/.ssh", "no key pairs in ~/.ssh")
        )
    } else {
        String::new()
    };
    let mut rows = vec![(
        PaletteRow::SshIdentity(ssh::IdentityChoice::Default),
        format!(
            "{}{}{}",
            tr(
                "الهوية الافتراضية (الوكيل / الإعداد)",
                "Default identity (agent / config)",
            ),
            mark(*current == ssh::IdentityChoice::Default),
            empty_hint,
        ),
    )];
    rows.extend(items.into_iter().map(|item| {
        let selected = matches!(current, ssh::IdentityChoice::File(path) if path == &item.path);
        (
            PaletteRow::SshIdentity(ssh::IdentityChoice::File(item.path)),
            format!("{}{}", item.name, mark(selected)),
        )
    }));
    rows
}

/// The canonical `user@host` (or `host`) for text typed into the add-host
/// palette. `None` when ssh would refuse it, so an invalid query never offers
/// a connect row that can only fail.
fn typed_ssh_host(query: &str) -> Option<String> {
    Some(ssh::target_from_token(query).ok()?.token())
}

/// The routes that still work when no host is saved: both files a host can
/// live in, named with the key each one needs.
fn ssh_source_rows() -> Vec<(PaletteRow, String)> {
    vec![
        (
            PaletteRow::OpenSshConfig,
            tr(
                "فتح ~/.ssh/config — أضف سطر Host",
                "Open ~/.ssh/config — add a Host line",
            )
            .to_string(),
        ),
        (
            PaletteRow::OpenSshHostsConfig,
            tr(
                "فتح config.json — قائمة ssh_hosts",
                "Open config.json — the ssh_hosts list",
            )
            .to_string(),
        ),
    ]
}

/// The row that starts the add-host input. It stays in the host list even
/// when hosts exist, so saving a new one never depends on the list being
/// empty.
fn add_ssh_host_row() -> (PaletteRow, String) {
    (
        PaletteRow::SshNewHost(None),
        tr(
            "إضافة مضيف الآن… — يُحفظ في config.json",
            "Add a host now… — saved to config.json",
        )
        .to_string(),
    )
}

/// The SSH list's empty state: add a host now, or open the file it belongs
/// in. Never a dead end, and both source paths are on screen.
fn ssh_empty_rows() -> Vec<(PaletteRow, String)> {
    let mut rows = vec![add_ssh_host_row()];
    rows.extend(ssh_source_rows());
    rows
}

/// The host rows, with the same add-host entry at the end. A list with hosts
/// is still a place to add one.
fn ssh_host_rows(hosts: Vec<ssh::HostItem>) -> Vec<(PaletteRow, String)> {
    let mut rows: Vec<(PaletteRow, String)> = hosts
        .into_iter()
        .map(|h| {
            // the whole destination: two users of one machine are two rows
            let label = format!("{} — {}", ssh::label_open(), h.token);
            (PaletteRow::SshHost(h.token), label)
        })
        .collect();
    rows.push(add_ssh_host_row());
    rows
}

/// The add-host palette: the typed destination first (Enter connects), then
/// the same file routes, so a typo is not the end of the menu.
fn add_ssh_host_rows(query: &str) -> Vec<(PaletteRow, String)> {
    let mut rows = Vec::new();
    if let Some(token) = typed_ssh_host(query) {
        rows.push((
            PaletteRow::SshNewHost(Some(token.clone())),
            lang::trf(
                "إضافة «{token}» وفتح الاتصال",
                "Add “{token}” and connect",
                &[("token", &token)],
            ),
        ));
    }
    rows.extend(ssh_source_rows());
    rows
}

/// The telnet input's one row: a parsed `host:port`, offered once the
/// target is safe. A half-typed or unsafe target offers nothing.
fn telnet_rows(query: &str) -> Vec<(PaletteRow, String)> {
    let Some((host, port)) = telnet::target(query) else {
        return Vec::new();
    };
    let token = format!("{host}:{port}");
    vec![(
        PaletteRow::TelnetConnect(token.clone()),
        lang::trf(
            "اتصال Telnet بـ {token}",
            "Telnet to {token}",
            &[("token", &token)],
        ),
    )]
}

/// The upload input's one row: the typed local path, offered verbatim.
/// Existence is checked when it runs, not while it is being typed.
fn sftp_upload_rows(query: &str) -> Vec<(PaletteRow, String)> {
    let path = query.trim();
    if path.is_empty() {
        return Vec::new();
    }
    vec![(
        PaletteRow::SftpUploadPath(path.to_string()),
        lang::trf("رفع «{path}»", "Upload “{path}”", &[("path", path)]),
    )]
}

/// The Arabic-font cycler's step: the ring is Auto (`None`), then each of
/// `choices` in order, wrapping both ways. An unknown current counts as
/// Auto.
#[cfg(test)]
fn step_arabic_font(choices: &[String], current: Option<&str>, dir: i32) -> Option<String> {
    let n = choices.len() as i32 + 1; // + Auto at position 0
    let at = current
        .and_then(|c| choices.iter().position(|x| x == c))
        .map_or(0, |i| i as i32 + 1);
    let next = (at + dir).rem_euclid(n);
    (next > 0).then(|| choices[next as usize - 1].clone())
}

/// What the rename palette names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenameTarget {
    Tab,
    Group,
}

/// Why the palette is open. This was a set of booleans, which allowed states
/// the UI never meant to show (two lists at once, a menu with no anchor).
/// One enum keeps the mode exclusive and makes the row source a single match.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PaletteMode {
    /// Ctrl+Shift+P: built-ins, groups, plugins, and child rows.
    Search,
    /// Open Quickly: every tab/pane, matched by title, command, host or cwd.
    QuickOpen,
    /// Search the actual scrollback of every tab and pane.
    GlobalSearch,
    /// The lines the last command printed; the query keeps those that hold it.
    OutputLines,
    /// Finished commands of every pane.
    History,
    /// Ctrl+Shift+R or the group menu: the query is the new name.
    Rename(RenameTarget),
    /// The pane's right-click menu, anchored at this window point.
    ContextMenu { at: (f64, f64) },
    /// The tab bar's shell list, anchored under the pointer.
    ShellMenu { at: (f64, f64) },
    /// A menu whose rows were made when it opened: a tab's own, and the one
    /// of the bar's menu button.
    TabMenu { at: (f64, f64) },
    /// A menu opened by a row of the menu under it.
    SubMenu { at: (f64, f64) },
    /// SSH hosts from config.json and `~/.ssh/config`.
    SshHosts,
    /// Type a `user@host`; Enter saves it to config.json and connects.
    AddSshHost,
    /// SSH private keys from `~/.ssh`.
    SshIdentity,
    /// Detached mux sessions.
    Detached,
    /// Saved snippets.
    Snippets,
    /// This window's clipboard paste history, newest first.
    PasteHistory,
    /// Ctrl+R in cmd: earlier commands, newest first.
    CommandHistory,
    /// Explicit paste transformations applied to the clipboard.
    PasteTransform,
    /// The port-forward manager.
    Forwards,
    /// Type a telnet `host` or `host:port`; Enter connects.
    Telnet,
    /// The SFTP host picker.
    SftpHosts,
    /// One remote directory: navigate, download, upload.
    Sftp,
    /// Type a local path; Enter uploads it to the remote cwd.
    SftpUpload,
    /// Workspace project search: the query drives a background walk of the
    /// focused pane's folder; rows are file:line:col hits.
    ProjectSearch,
    /// M46: named layouts — apply, delete, or save the current arrangement.
    Layouts,
    /// M46: the query is the name for the current tab's layout.
    SaveLayout,
}

/// The lists the palette's tabs lead to. Tab and Shift+Tab walk them.
const PALETTE_TABS: [PaletteMode; 5] = [
    PaletteMode::Search,
    PaletteMode::QuickOpen,
    PaletteMode::ProjectSearch,
    PaletteMode::GlobalSearch,
    PaletteMode::History,
];

/// Which tab this list is. `None` for a menu and for a list of one job.
fn palette_tab(mode: PaletteMode) -> Option<usize> {
    PALETTE_TABS.iter().position(|&tab| tab == mode)
}

fn palette_tab_label(mode: PaletteMode) -> &'static str {
    match mode {
        PaletteMode::QuickOpen => tr("التبويبات", "Tabs"),
        PaletteMode::ProjectSearch => tr("الملفات", "Files"),
        PaletteMode::GlobalSearch => tr("المخرجات", "Output"),
        PaletteMode::History => tr("سجل", "History"),
        _ => tr("الأوامر", "Commands"),
    }
}

impl PaletteMode {
    /// The popup's window anchor, when this mode is a right-click menu.
    fn menu_anchor(self) -> Option<(f64, f64)> {
        match self {
            Self::ContextMenu { at }
            | Self::ShellMenu { at }
            | Self::TabMenu { at }
            | Self::SubMenu { at } => Some(at),
            _ => None,
        }
    }

    /// Rows for this mode come from live shell detection instead of `extras`,
    /// so the reader tree stamps it.
    fn is_shell_menu(self) -> bool {
        matches!(self, Self::ShellMenu { .. })
    }
}

/// The palette's rows while naming a tab or a group: the typed name first,
/// so Enter takes it, then the way back to the default label (the folder
/// name for a tab, the number for a group).
fn rename_rows(target: RenameTarget, query: &str) -> Vec<(PaletteRow, String)> {
    let mut rows = Vec::new();
    let name = clean_tab_name(query);
    match target {
        RenameTarget::Tab => {
            if let Some(name) = name {
                rows.push((
                    PaletteRow::RenameTab(Some(name.clone())),
                    lang::trf(
                        "تسمية التبويب «{name}»",
                        "Name the tab “{name}”",
                        &[("name", &name)],
                    ),
                ));
            }
            rows.push((
                PaletteRow::RenameTab(None),
                tr("إعادة اسم المجلد", "Back to the folder name").to_string(),
            ));
        }
        RenameTarget::Group => {
            if let Some(name) = name {
                rows.push((
                    PaletteRow::RenameGroup(Some(name.clone())),
                    lang::trf(
                        "تسمية المجموعة «{name}»",
                        "Name the group “{name}”",
                        &[("name", &name)],
                    ),
                ));
            }
            rows.push((
                PaletteRow::RenameGroup(None),
                tr("إعادة رقم المجموعة", "Back to the group number").to_string(),
            ));
        }
    }
    rows
}

/// The palette's group rows: show another group, move the active tab
/// into one (or into a new group), and name the group on screen. `groups`
/// is (id, label) in order; nothing to switch to or move into with one
/// group, so only the move-to-new row shows then. A move that would leave
/// the tab where it is is not offered.
fn group_rows(groups: &[(u32, String)], active: u32) -> Vec<(PaletteRow, String)> {
    let mut rows = Vec::new();
    for (id, label) in groups.iter().filter(|(id, _)| *id != active) {
        rows.push((
            PaletteRow::ShowGroup(*id),
            format!("{}: {label}", tr("المجموعة", "Group")),
        ));
    }
    for (id, label) in groups.iter().filter(|(id, _)| *id != active) {
        rows.push((
            PaletteRow::MoveToGroup(Some(*id)),
            lang::trf(
                "نقل التبويب إلى «{label}»",
                "Move tab to “{label}”",
                &[("label", label)],
            ),
        ));
    }
    rows.push((
        PaletteRow::MoveToGroup(None),
        tr("نقل التبويب إلى مجموعة جديدة", "Move tab to a new group").to_string(),
    ));
    if groups.len() > 1 {
        rows.push((
            PaletteRow::OpenRenameGroup,
            tr("تسمية المجموعة", "Rename group").to_string(),
        ));
    }
    rows
}

/// Longest PTY-influenced string the window chrome draws, in chars.
const CHROME_TEXT_MAX: usize = 120;

/// BAYAN-012: one sanitizer for every string the chrome draws that a program
/// can shape (the cockpit's `▶ cmd`, its idle cwd, the close guard's command).
/// Control, bidi and zero-width characters (bar the Persian joiners) become
/// visible markers (`<RLO>`)
/// via `link::preview`, the same treatment the link cards give, and the text
/// is capped. A spoofed RLO can no longer make the row say something else.
fn chrome_text(raw: &str) -> String {
    // the path form keeps ZWNJ/ZWJ: a Persian folder or command name is
    // spelled with them, and they cannot reorder the row
    link::preview_with(raw, CHROME_TEXT_MAX, link::is_forbidden_in_path)
}

/// Counted form of «لوحة», the same agreement as the paste card's lines.
fn arabic_panes(n: usize) -> String {
    match n {
        2 => "لوحتين".to_string(),
        3..=10 => format!("{n} لوحات"),
        _ => format!("{n} لوحة"),
    }
}

/// The card's note when Enter will also type into `others` broadcast panes.
/// `others` is the extra panes, so the note counts the focused one too.
fn broadcast_note(others: usize) -> Option<String> {
    let n = others + 1;
    (n >= 2).then(|| {
        let count = if lang::rtl() {
            arabic_panes(n)
        } else {
            n.to_string()
        };
        lang::trf(" — يُرسل إلى {n}", " — goes to {n} panes", &[("n", &count)])
    })
}

/// Whether a card raised for `raised_for` may still send (R-02): only into
/// the same pane. A card with no pane (no tab was open) sends nowhere.
fn card_still_targets(raised_for: Option<u64>, focused: Option<u64>) -> bool {
    raised_for.is_some() && raised_for == focused
}

/// Drop a confirm card whose pane is one of `removed`.
///
/// The card is painted over the whole window. Closing that pane, closing
/// its tab, or the shell exiting otherwise leaves it up on top of a
/// different tab, where Enter does nothing (`card_still_targets` already
/// refuses the send). A card for a pane that is still open stays. A card
/// with no pane id matches nothing.
///
/// `blocked_link` is not cleared here. It is not keyed by a pane: it is a
/// window-level refuse or confirm for a URL, and closing a shell must not
/// dismiss it.
fn dismiss_paste_for(pending: &mut Option<PendingPaste>, removed: &[u64]) {
    if pending
        .as_ref()
        .is_some_and(|p| p.pane.is_some_and(|id| removed.contains(&id)))
    {
        *pending = None;
    }
}

/// Chars of preview per card row; the card is 62 cells wide.
const CARD_ROW_CHARS: usize = 56;
/// Visible rows of a Lua approval card. The rest scroll.
const LUA_CARD_ROWS: usize = 12;
/// After Enter reveals a script, the next Enter is ignored until this
/// passes, so a held key cannot approve on autorepeat.
const LUA_APPROVE_DELAY: std::time::Duration = std::time::Duration::from_millis(700);

/// Change one action on the saved map and the same action on the runtime
/// map. A chord that exists only on the runtime map — a `config.lua`
/// binding — is left where it is.
fn apply_shortcut(
    saved: &mut Option<std::collections::HashMap<String, String>>,
    runtime: &mut Option<std::collections::HashMap<String, String>>,
    action_id: &str,
    chord: Option<String>,
) {
    put_binding(saved, action_id, chord.clone());
    put_binding(runtime, action_id, chord);
}

fn put_binding(
    map: &mut Option<std::collections::HashMap<String, String>>,
    action_id: &str,
    chord: Option<String>,
) {
    match chord {
        Some(c) => {
            map.get_or_insert_with(Default::default)
                .insert(action_id.to_string(), c);
        }
        None => {
            let empty = map.as_mut().is_some_and(|m| {
                m.remove(action_id);
                m.is_empty()
            });
            if empty {
                *map = None;
            }
        }
    }
}

/// The rows the approval card paints, and whether the last row is in view.
fn lua_card_window(rows: &[String], scroll: usize) -> (Vec<String>, usize, bool) {
    if rows.len() <= LUA_CARD_ROWS {
        return (rows.to_vec(), 0, true);
    }
    let max = rows.len() - LUA_CARD_ROWS;
    let scroll = scroll.min(max);
    let at_end = scroll >= max;
    (
        rows[scroll..scroll + LUA_CARD_ROWS].to_vec(),
        scroll,
        at_end,
    )
}

fn approval_ready(not_before: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    not_before.is_none_or(|t| now >= t)
}

/// The card's preview rows. A paste shows one elided row, as before. A
/// plugin command shows ALL of what Enter will type (R-03), wrapped into
/// rows, with CR as ␍. The 512-char cap stays within ten rows because
/// plugin load rejects every character this preview would expand.
fn card_preview(kind: PendingKind, text: &str) -> Vec<String> {
    // A plugin command and a Lua file show every character the card is
    // holding (R-03). A paste stays one elided row.
    if !matches!(kind, PendingKind::Command | PendingKind::ApproveLua) {
        return vec![term::paste_preview(text, 48)];
    }
    let full = term::paste_preview(text, usize::MAX);
    let chars: Vec<char> = full.chars().collect();
    let rows: Vec<String> = chars
        .chunks(CARD_ROW_CHARS)
        .map(|c| c.iter().collect())
        .collect();
    if rows.is_empty() {
        vec![String::new()]
    } else {
        rows
    }
}

/// The shortcut shown beside a palette or menu row: the live chord of a
/// built-in action, nothing for anything else.
fn row_shortcut(keymap: &[(keybinds::Action, keybinds::Chord)], row: &PaletteRow) -> String {
    match row {
        PaletteRow::Builtin(a) => keymap
            .iter()
            .find(|(act, _)| act == a)
            // the user can have given its default to another action
            .filter(|(_, c)| keybinds::lookup(keymap, *c) == Some(*a))
            .map(|(_, c)| c.display())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// The palette text for a plugin action: always badged «إضافة», so a plugin
/// row is told apart from Bayan's own at a glance (BAYAN-007).
fn plugin_row_label(label: &str) -> String {
    format!("{} — {label}", tr("إضافة", "Plugin"))
}

/// The SSH-menu row that opens the SFTP host picker.
fn sftp_label_open() -> &'static str {
    tr("تصفح الملفات (SFTP)", "Browse files (SFTP)")
}

/// The SSH-menu row that opens the port-forward manager.
fn forwards_label_open() -> &'static str {
    tr("تحويلات المنافذ", "Port forwards")
}

/// What a plugin action holds for the confirm card: its text is never typed
/// without one (BAYAN-007).
fn plugin_pending(label: &str, send: &str, pane: Option<u64>) -> PendingPaste {
    let (lines, chars) = match term::needs_paste_guard(send) {
        Some(g) => (g.lines, g.chars),
        None => (1, send.chars().count()),
    };
    PendingPaste {
        kind: PendingKind::Command,
        pane,
        text: send.to_string(),
        lines,
        chars,
        reason: format!(
            "{} — {label}",
            tr("إضافة تريد كتابة نص", "A plugin wants to type text")
        ),
        lua: None,
        scroll: 0,
        saw_end: true,
        editing: false,
    }
}

/// A transform's input is one explicit clipboard read. Empty or missing
/// clipboard text is an error, not an empty payload silently sent.
fn transformed_clipboard(
    transform: paste::Transform,
    clipboard: Option<String>,
) -> Result<String, String> {
    let text = clipboard.filter(|t| !t.is_empty()).ok_or_else(|| {
        tr(
            "الحافظة فارغة — انسخ نصًا أولًا",
            "Clipboard is empty — copy some text first",
        )
        .to_string()
    })?;
    transform.apply(&text)
}

fn global_query_mode(query: &str) -> (&str, bool) {
    let query = query.trim();
    query
        .strip_prefix("re:")
        .map_or((query, false), |pattern| (pattern, true))
}

/// Which tab a list row means: its place in the tab bar, and the pane's
/// number after a dot when the tab is split. Tabs often share one title, and
/// then this is all that tells them apart.
fn tab_number(tab: usize, pane: usize, panes: usize) -> String {
    if panes > 1 {
        format!("#{}.{}", tab + 1, pane + 1)
    } else {
        format!("#{}", tab + 1)
    }
}

fn quick_open_label(number: &str, title: &str, command: &str, running: &str, cwd: &str) -> String {
    let mut parts = vec![number.to_string(), title.to_string()];
    for detail in [command, running, cwd] {
        let detail = detail.trim();
        if !detail.is_empty() && !parts.iter().any(|part| part == detail) {
            parts.push(detail.to_string());
        }
    }
    parts.join(" · ")
}

/// Extra session badges shown by the cockpit: the tracked user/host and the
/// number of captured build issues. Empty when there is nothing to add.
fn session_status_badges(identity: &shellintel::Identity, issue_count: usize) -> String {
    let mut badges = String::new();
    if !identity.is_empty() {
        badges.push_str(" · ");
        badges.push_str(&chrome_text(&identity.label()));
    }
    if issue_count > 0 {
        badges.push_str(&format!(" · ⚠{issue_count}"));
    }
    badges
}

fn palette_extras(
    profiles: &[shells::Shell],
    links: &[link::LinkSpan],
    favorites: &[String],
) -> Vec<(PaletteRow, String)> {
    let mut rows: Vec<_> = profiles
        .iter()
        .filter(|shell| shell.pinned)
        .map(|shell| {
            (
                PaletteRow::PinnedTab(shell.token()),
                format!(
                    "★ {} — {}",
                    tr("تبويب مثبت", "Pinned tab"),
                    shell.display_label()
                ),
            )
        })
        .collect();
    rows.extend(
        favorites
            .iter()
            .filter(|command| !command.trim().is_empty())
            .map(|command| {
                (
                    PaletteRow::FavoriteCommand(command.clone()),
                    format!("★ {} — {command}", tr("أمر مثبت", "Pinned command")),
                )
            }),
    );
    rows.extend(profiles.iter().filter(|shell| !shell.pinned).map(|shell| {
        (
            PaletteRow::Shell(shell.token()),
            format!(
                "{} — {}",
                tr("تبويب جديد", "New tab"),
                shell.display_label()
            ),
        )
    }));
    rows.push((
        PaletteRow::InsertCommand("claude"),
        tr("إدراج أمر كلاود — claude", "Insert Claude command — claude").into(),
    ));
    rows.push((
        PaletteRow::InsertCommand("claude --continue"),
        tr(
            "متابعة محادثة كلاود — claude --continue",
            "Continue Claude conversation — claude --continue",
        )
        .into(),
    ));
    let mut seen = std::collections::HashSet::new();
    for span in links {
        let text = match &span.kind {
            link::LinkKind::Osc { uri, .. } | link::LinkKind::Url { uri } => uri,
            link::LinkKind::File { path, .. } => path,
        };
        if text.is_empty() || !seen.insert(text.clone()) {
            continue;
        }
        let shown = link::fit_status_bar(&span.tooltip(None), 90).text();
        rows.push((
            PaletteRow::CopyText(text.clone()),
            format!("{} — {shown}", tr("نسخ", "Copy")),
        ));
        if seen.len() >= 100 {
            break;
        }
    }
    rows
}

/// Case-insensitive filter on the label the user actually sees: substring
/// matches keep their category order first, then fuzzy subsequence matches
/// ranked by score (contiguity and word starts win), ties in category order.
fn filter_palette_rows(rows: Vec<(PaletteRow, String)>, query: &str) -> Vec<(PaletteRow, String)> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return rows;
    }
    let mut out = Vec::new();
    let mut fuzzy: Vec<(i32, usize, (PaletteRow, String))> = Vec::new();
    for (i, row) in rows.into_iter().enumerate() {
        // Phase 4a: a divider never matches a query.
        if matches!(row.0, PaletteRow::Separator) {
            continue;
        }
        let label = row.1.to_lowercase();
        if label.contains(&q) {
            out.push(row);
        } else if let Some(score) = fuzzy_score(&q, &label) {
            fuzzy.push((score, i, row));
        }
    }
    fuzzy.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    out.extend(fuzzy.into_iter().map(|(_, _, row)| row));
    out
}

/// The link span an issue row opens: the location joined to the pane folder
/// when relative, parsed by the link scanner's own path:line:col rules —
/// one parser, not a second copy of what a Ctrl+click recognises.
fn issue_jump_span(cwd: Option<&str>, location: &str) -> Option<link::LinkSpan> {
    let joined = match cwd {
        Some(cwd) if !std::path::Path::new(location).is_absolute() => std::path::Path::new(cwd)
            .join(location)
            .to_string_lossy()
            .into_owned(),
        _ => location.to_string(),
    };
    let hit = link::find_files(&joined).into_iter().next()?;
    Some(link::LinkSpan {
        start_col: 0,
        end_col: 0,
        kind: link::LinkKind::File {
            path: hit.path,
            line: hit.line,
            col: hit.col,
        },
    })
}

/// Subsequence score of `q` in `label` (both lowercased): every query char
/// must appear in order. Consecutive hits and word-start hits score higher,
/// so `sp` prefers "Split Pane" over "Search Project". `None` = no match.
fn fuzzy_score(q: &str, label: &str) -> Option<i32> {
    let mut score = 0i32;
    let mut prev: Option<usize> = None;
    let mut at_word_start = true;
    let mut li = 0usize;
    let chars: Vec<char> = label.chars().collect();
    for qc in q.chars() {
        let mut found = None;
        while li < chars.len() {
            let c = chars[li];
            let start = at_word_start;
            at_word_start = !c.is_alphanumeric();
            if c == qc {
                found = Some((li, start));
                li += 1;
                break;
            }
            li += 1;
        }
        let (pos, start) = found?;
        score += 1;
        if prev.is_some_and(|p| pos == p + 1) {
            score += 3;
        }
        if start {
            score += 2;
        }
        prev = Some(pos);
    }
    Some(score)
}

/// M44: hint-jump labels over the focused pane's visible links and over what
/// can be copied from it (`pick.rs`). Chips hold owned picks captured at arm time; `invalidate_focused_links` drops the
/// whole state whenever the link cache goes stale (damage, scroll, relayout),
/// so a chip can never point at a row that moved under it.
struct HintState {
    chips: Vec<HintChip>,
    prefix: String,
}

struct HintChip {
    row: usize,
    label: String,
    pick: link::Pick,
}

/// What the renderer draws: pane rect, viewport row, logical col, label, and
/// whether the label copies rather than opens.
type HintChipView = (render::Rect, usize, usize, String, bool);

/// What a finished label does. A small letter opens a link and copies
/// anything else; a capital copies either.
fn hint_opens(pick: &link::Pick, capital: bool) -> Option<&link::LinkSpan> {
    pick.link.as_ref().filter(|_| !capital)
}

/// The letter a hint label is typed with, by the key's place on the keyboard,
/// so an Arabic layout types them too.
fn hint_letter(physical: winit::keyboard::PhysicalKey) -> Option<char> {
    let winit::keyboard::PhysicalKey::Code(code) = physical else {
        return None;
    };
    keys::pc101_unshifted(code).filter(char::is_ascii_lowercase)
}

/// UI/UX 4d: a menu opens with no highlighted row. The sentinel is out of
/// range, so no row draws selected and Enter cannot run an item by accident.
const MENU_NO_SEL: usize = usize::MAX;

/// The row index the frame highlights: the sentinel highlights none.
fn menu_view_sel(sel: usize, n: usize) -> usize {
    if sel == MENU_NO_SEL {
        n
    } else {
        sel.min(n.saturating_sub(1))
    }
}

/// Arrow movement from the no-selection state enters at the near end.
/// Phase 4a: dividers are skipped — `selectable[i]` is false for them.
fn menu_arrow_sel(sel: usize, step: i32, selectable: &[bool]) -> usize {
    let n = selectable.len();
    if n == 0 || !selectable.iter().any(|&s| s) {
        return MENU_NO_SEL;
    }
    let mut at = if sel == MENU_NO_SEL {
        let near = if step > 0 { 0 } else { n - 1 };
        if selectable[near] {
            return near;
        }
        near
    } else {
        sel.min(n - 1)
    };
    for _ in 0..n {
        at = keyroute::cycle(at, step, n);
        if selectable[at] {
            return at;
        }
    }
    MENU_NO_SEL
}

/// `n` unique lowercase labels, none the start of another, so a typed prefix
/// always narrows to one chip. As many of the first ones as can have a single
/// letter do; the letters left over start the two-letter ones. At most 26².
fn hint_labels(n: usize) -> Vec<String> {
    let letter = |i: usize| char::from(b'a' + i as u8);
    let singles = if n <= 26 {
        n
    } else {
        // `s` singles leave room for (26 - s) * 26 pairs
        (0..26).rev().find(|s| s + (26 - s) * 26 >= n).unwrap_or(0)
    };
    let pairs = (singles..26).flat_map(|a| (0..26).map(move |b| (a, b)));
    (0..singles)
        .map(|i| letter(i).to_string())
        .chain(pairs.map(|(a, b)| format!("{}{}", letter(a), letter(b))))
        .take(n)
        .collect()
}

/// Ctrl+Shift+P: type to filter, arrows to move, Enter to run.
struct Palette {
    query: String,
    /// the one thing this palette is: search, rename, a menu, or a child list
    mode: PaletteMode,
    sel: usize,
    extras: Vec<(PaletteRow, String)>,
    pressed: Option<(usize, PaletteRow)>,
    wheel: f32,
    /// the first row on screen, in a menu longer than the window
    first: usize,
    /// how wide the menu is: what its widest rows so far needed
    /// (`measure_menu`); the centred palette has its own width
    width: i32,
    /// the menu whose selected row opened this one; still on screen
    under: Option<Box<Palette>>,
}

impl Palette {
    /// The first actions sit side by side: the menu under the pointer, until
    /// something is typed.
    fn quick(&self) -> bool {
        matches!(self.mode, PaletteMode::ContextMenu { .. }) && self.query.is_empty()
    }

    /// The list was filtered anew: the first row, and on screen.
    fn rewind(&mut self) {
        (self.sel, self.first) = (0, 0);
    }

    /// This one, then each menu under it.
    fn chain(&self) -> impl Iterator<Item = &Palette> {
        std::iter::successors(Some(self), |p| p.under.as_deref())
    }
}

/// The line drawn in a seam with `room` pixels on each side of it. It runs on
/// through the padding where the seam ends at the content's edge, and through
/// the room of the line it meets elsewhere, so lines join.
fn divider_line(d: &layout::Divider, content: render::Rect, room: i32, pad: i32) -> render::Rect {
    let (x, y, w, h) = d.line;
    let reach = |edge: bool| if edge { pad } else { room };
    match d.axis {
        Orientation::Row => {
            let above = reach(y <= content.1);
            let below = reach(y + h >= content.1 + content.3);
            let thick = (w - room * 2).max(1);
            (x + room, y - above, thick, h + above + below)
        }
        Orientation::Column => {
            let before = reach(x <= content.0);
            let after = reach(x + w >= content.0 + content.2);
            let thick = (h - room * 2).max(1);
            (x - before, y + room, w + before + after, thick)
        }
    }
}

/// A frame's snapshot of the palette, or of one of the menus on screen.
struct PaletteView {
    query: String,
    rows: Vec<render::MenuRow>,
    sel: usize,
    first: usize,
    width: i32,
    /// where the menu hangs from; `None` for the centred palette
    anchor: Option<(f64, f64)>,
    /// which of the palette's tabs is open
    tab: Option<usize>,
}

/// A frame's snapshot of the picker: (names, previews, selected row).
type PoshView = (Vec<String>, Vec<Option<Vec<u8>>>, usize);

/// The prompt picker: theme names with LIVE previews rendered by oh-my-posh
/// itself, so what you see is the prompt you get.
struct PoshPicker {
    names: Vec<String>,
    /// preview ANSI per name, filled in by the `bayan-posh` worker as each
    /// subprocess finishes (None = not rendered yet, or no preview)
    previews: Vec<Option<Vec<u8>>>,
    /// a row already handed to the worker. `previews` stays None both while
    /// that run is in flight and when the theme has no preview, so without
    /// this a second highlight starts oh-my-posh again.
    asked: Vec<bool>,
    sel: usize,
    /// which open this is: a preview from an earlier, closed picker is dropped
    generation: u64,
    /// the worker's queue: (row, theme, eager)
    work: std::sync::mpsc::Sender<(usize, String, bool)>,
}

/// Bumped on every picker open and close; the preview worker stops as soon
/// as it no longer matches its own generation (BAYAN-006).
static POSH_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether highlight `i` still needs a preview subprocess. A row that was
/// already asked, or that already has ANSI, does not.
fn claim_posh_preview(asked: &mut [bool], have_preview: bool, i: usize) -> bool {
    if have_preview || asked.get(i).copied().unwrap_or(true) {
        return false;
    }
    asked[i] = true;
    true
}

/// One burst of preview requests, as the worker runs it (R-04): every eager
/// row (featured + selected on open), then only the NEWEST highlight request.
/// The second list is highlight rows that will not run. The picker clears
/// their claims, so coming back asks again instead of leaving the row blank.
fn collapse_posh_requests(
    burst: Vec<(usize, String, bool)>,
) -> (Vec<(usize, String, bool)>, Vec<usize>) {
    let last_hl = burst.iter().rposition(|r| !r.2);
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for (k, row) in burst.into_iter().enumerate() {
        if row.2 || Some(k) == last_hl {
            kept.push(row);
        } else {
            dropped.push(row.0);
        }
    }
    // A row that also runs (the newest highlight, or an eager copy of it)
    // is not dropped: clearing that claim would start oh-my-posh twice.
    dropped.retain(|i| !kept.iter().any(|row| row.0 == *i));
    (kept, dropped)
}

/// Clear claims the worker did not run. A row whose preview already arrived
/// stays claimed. Returns whether `sel` was released and still has nothing
/// to show, so the picker can ask again without another key.
fn release_dropped_posh(
    asked: &mut [bool],
    arrived: &[bool],
    dropped: &[usize],
    sel: usize,
) -> bool {
    let mut again = false;
    for &j in dropped {
        if arrived.get(j).copied().unwrap_or(false) {
            continue;
        }
        let Some(slot) = asked.get_mut(j) else {
            continue;
        };
        if *slot && j == sel {
            again = true;
        }
        *slot = false;
    }
    again
}

/// Keys `BAYAN_TAP` still has to deliver. The first one waits until the
/// prompt has been quiet; later ones are `TAP_GAP` apart so each echo is
/// its own latency sample.
struct TapPlan {
    left: u32,
    sent: u32,
    /// Set once the quiet wait has elapsed. Output after this does not
    /// push the first key back.
    armed: bool,
    next: Option<Instant>,
}

#[derive(Debug)]
enum TapStep {
    Wait(Instant),
    Send {
        backspace: bool,
        wake: Option<Instant>,
    },
}

impl TapPlan {
    fn new(n: u32) -> Self {
        Self {
            left: n,
            sent: 0,
            armed: false,
            next: None,
        }
    }

    fn poll(&mut self, now: Instant, ready: bool, last_output: Option<Instant>) -> Option<TapStep> {
        if self.left == 0 {
            return None;
        }
        if !self.armed {
            if !ready {
                return None;
            }
            let since = last_output?;
            let quiet_at = since + TAP_QUIET;
            if now < quiet_at {
                return Some(TapStep::Wait(quiet_at));
            }
            self.armed = true;
            self.next = Some(now);
        }
        let due = self.next?;
        if now < due {
            return Some(TapStep::Wait(due));
        }
        let backspace = self.sent % 2 == 1;
        self.sent += 1;
        self.left -= 1;
        let wake = if self.left > 0 {
            let at = now + TAP_GAP;
            self.next = Some(at);
            Some(at)
        } else {
            self.next = None;
            None
        };
        Some(TapStep::Send { backspace, wake })
    }
}

/// A left press on a tab arms a reorder drag (Phase C2). It engages past a
/// small horizontal threshold; `target` is the visible slot the pointer would
/// drop the tab into, and release moves it there via the keyboard primitive.
#[derive(Clone, Copy)]
struct TabDrag {
    tab: usize,
    start: PhysicalPosition<f64>,
    target: usize,
    engaged: bool,
    /// The tab to show while the pointer is over the panes: the one that was
    /// on screen before the press. `None` with no other tab in the group.
    under: Option<usize>,
    /// The edge of a pane of `under` where release docks the tab.
    dock: Option<layout::Dock>,
}

/// A Ctrl+Alt+left press in a pane arms a swap drag (Phase C3a): release over
/// another pane exchanges their layout slots. `target` follows the pointer.
#[derive(Clone, Copy)]
struct PaneSwap {
    src: usize,
    target: usize,
    engaged: bool,
}

#[derive(Clone, Copy)]
enum DebugSpell {
    Menu,
    Fix(u32),
}

struct App {
    /// the prompt picker, when open
    posh: Option<PoshPicker>,
    /// when a PTY-triggered toast last fired — rate-limits program output
    /// that asks for attention in a loop
    last_toast: Option<Instant>,
    /// most-recently-used tab history for Ctrl+Tab
    mru: mru::Mru,
    /// tab groups in display order; each tab names its own (`groups.rs`)
    groups: groups::Groups,
    /// the group the next spawned tab joins instead of the active one —
    /// set only for the one spawn that creates or restores a group
    spawn_group: Option<u32>,
    /// the tabs closed in this window, the last one at the end; in memory only
    closed_tabs: Vec<ClosedTab>,
    /// a pasted picture is on its way to the disk
    saving_picture: bool,
    /// the command palette, when open
    palette: Option<Palette>,
    /// spelling verdicts, and the thread that gives them (`spell.rs`)
    speller: spell::Speller,
    side: side::Side,
    /// the misspelled word the open right-click menu is about, and its pane
    menu_word: Option<(u64, spell::Found)>,
    /// the card on screen and since when: its buttons wait (`card_pointer`)
    card_shown: Option<input::CardShown>,
    /// the right-click that just pasted: a second one opens the menu
    right_paste: Option<mouse::RightPaste>,
    /// a chosen correction on its way into the program
    spell_fix: Option<spell::Fix>,
    /// the theme on screen because its row is selected, not chosen yet
    theme_preview: Option<ThemePick>,
    /// Live connection to `bayan --mux-server`. Absent unless `mux.enabled`
    /// and a mux action has already needed it. Closing the window does not
    /// kill this process when a session was detached.
    mux_client: Option<mux::MuxClient>,
    /// The background inventory only. `shell_profiles` is this merged with
    /// `config.profiles`; keeping the two apart means a config reload can
    /// rebuild the merged list without detecting again.
    detected_shells: Vec<shells::Shell>,
    shell_profiles: Vec<shells::Shell>,
    shell_profiles_ready: bool,
    startup_pending: bool,
    /// last click on the empty title strip — powers double-click-to-maximise
    last_strip_click: Option<std::time::Instant>,
    proxy: EventLoopProxy<UserEvent>,
    window: Option<Arc<Window>>,
    gpu: Option<screen::Screen>,
    /// The device being opened on its own thread (`gpu::warm`).
    warm_gpu: Option<std::sync::mpsc::Receiver<Option<gpu::Warm>>>,
    renderer: Option<render::Renderer>,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    size: TermSize,
    modifiers: ModifiersState,
    first_frame: bool,
    first_output: bool,
    /// last frame's quad bytes — an identical frame skips the GPU submit
    /// (a still terminal stops re-rendering; laptop battery thanks you)
    last_frame: Vec<u8>,
    last_frame_size: Option<winit::dpi::PhysicalSize<u32>>,
    /// Scratch quad/image buffers reused across frames. `redraw` takes them,
    /// clears them, and puts them back, so a full repaint does not reallocate
    /// the (often tens-of-thousands-of-quads) vertex buffer every frame. This
    /// matters most on low-end CPUs where allocator churn shows up as jank.
    frame_verts: Vec<gpu::Vertex>,
    frame_sprites: Vec<render::ImageSprite>,
    cursor_pos: PhysicalPosition<f64>,
    /// The cursor box last given to `set_ime_cursor_area`.
    ime_spot: Option<(i32, i32, i32, i32)>,
    /// The IME context was rebuilt (`Ime::Enabled`) or the window focused
    /// again. Windows forgot the composition window; send the same box
    /// again even when it has not moved (winit#2569).
    ime_area_reset: bool,
    /// Grab, motion dedupe, focus-in memory, and the local selection drag.
    /// A focus loss drops all of them together.
    mouse: mouse::Route,
    /// the pane a mouse selection started in (drags don't cross panes)
    sel_pane: Option<u64>,
    drag_anchor: Option<(Point, Side)>,
    /// divider being dragged (between pane i and i+1)
    drag_divider: Option<usize>,
    /// a tab reorder drag armed by a left press on the bar (Phase C2)
    tab_drag: Option<TabDrag>,
    /// a pane swap drag armed by Ctrl+Alt+left press in a pane (Phase C3a)
    pane_swap: Option<PaneSwap>,
    /// Per-pane scrollbar: hover, thumb drag, and when it was last scrolled.
    bars: scrollbar::Bars,
    /// the agent cockpit overlay (Ctrl+Shift+D): one glance at every tab
    cockpit: bool,
    cockpit_sel: usize,
    /// a paste or a drop awaiting Enter/Esc (EasyTer's paste guard)
    pending_paste: Option<PendingPaste>,
    /// a close awaiting Enter/Esc (a command is still running)
    pending_close: Option<CloseTarget>,
    swallow_guard_release: bool,
    /// link under the pointer: underline + the target in the pane status
    link_hover: Option<LinkHover>,
    /// a refused link, or a userinfo URL waiting for Enter.
    blocked_link: Option<BlockedLink>,
    /// Link spans per pane row. Invalidated on PTY damage, scroll, relayout.
    link_cache: link::SpanCache,
    /// last keystroke sent to a PTY — the cursor blinks for 15s after it,
    /// then parks solid so an idle window stops re-rendering (M14's win)
    last_input: Instant,
    /// the blink phase the last frame actually drew (change → redraw)
    blink_drawn_on: bool,
    /// `WindowEvent::Occluded(true)`. Windows does not emit this today;
    /// minimized and hidden cover the cases it does not.
    occluded: std::cell::Cell<bool>,
    /// Client size is 0×0, or `Window::is_minimized`.
    minimized: std::cell::Cell<bool>,
    /// Quake hide, or `is_visible() == Some(false)` after the first frame.
    /// The startup window is created hidden and is not this: the first
    /// frame still has to paint.
    hidden: std::cell::Cell<bool>,
    /// The window was closed and its programs go on (`keep.rs`).
    kept: bool,
    /// the settings panel (Ctrl+,) with its selected row, when open
    settings: Option<usize>,
    settings_query: String,
    settings_focus: Option<Spot>,
    settings_hover: Option<Spot>,
    /// UI/UX 3c/3d: (kind, query, sel, scroll) of the open choice dropdown
    settings_menu: Option<(u8, String, usize, usize)>,
    /// UI/UX 2a/2b: the HWND was created without a redirection bitmap, so
    /// opacity is per-pixel content alpha, not a whole-window layered fade
    composition_transparent: bool,
    opacity_restart_noticed: bool,
    /// Phase 4c: does the clipboard hold text? Sampled when the context
    /// menu opens, so Paste hides when there is nothing to paste.
    menu_can_paste: bool,
    /// window focus (finish notifications only fire when nobody's looking)
    focused: bool,
    clicks: ClickTracker,
    wheel_accum: f32,
    /// Per-pane sub-line scroll. Empty unless `scroll.smooth` is on, so a
    /// disabled wheel never shifts a row.
    smooth: std::collections::HashMap<u64, scroll::PaneScroll>,
    /// Last time an easing notch was sampled. None while nothing is pending.
    smooth_at: Option<Instant>,
    /// What a frame costs here, and the output frame that is waiting.
    pace: pace::Pacer,
    /// Last alt-screen bit seen per pane, so a transition clears the offset
    /// even when no wheel notch is still easing.
    alt_seen: std::collections::HashMap<u64, bool>,
    search: Option<SearchState>,
    hints: Option<HintState>,
    macros: copymode::Macros,
    macro_await: Option<copymode::MacroAwait>,
    layouts: Vec<layouts::Layout>,
    clipboard: Option<arboard::Clipboard>,
    /// Claude mode follows (alt screen + claude command) automatically;
    /// Ctrl+F2 switches to manual and back (EasyTer's toggle semantics).
    auto_follow: bool,
    claude_manual: bool,
    config: config::UserConfig,
    /// Pixel budget shared by every pane. Caps are the ones from config at
    /// startup; a later edit applies to the next launch, like scrollback.
    image_budget: Arc<images::ImageBudget>,
    /// The config.json document. Lua overrides live only in `config`.
    json_config: config::UserConfig,
    config_load_error: Option<String>,
    startup_error: Option<String>,
    /// Executable Lua plugins that passed the allowlist and the hash approval.
    lua_plugins: lua_host::PluginSet,
    /// config.lua and plugins the confirm card has not approved yet.
    lua_pending: Vec<lua_host::PendingScript>,
    /// Hashes dismissed this session, so a reload does not raise them again.
    lua_skipped: Vec<String>,
    /// Text a Lua callback wants typed. Shown on the plugin confirm card.
    lua_send_queue: std::collections::VecDeque<lua_host::PluginSend>,
    /// Lua failures to show once the window exists. Never fatal.
    lua_errors: Vec<String>,
    /// Set when the token is elevated and scripts were left unloaded.
    lua_notice: Option<String>,
    /// Ignore Enter briefly when a Lua or clipboard consent card first appears.
    approve_not_before: Option<std::time::Instant>,
    /// every rebindable action's effective chord (defaults + config)
    keymap: Vec<(keybinds::Action, keybinds::Chord)>,
    /// The control pipe is open: see `serve_ctl`.
    ctl_served: bool,
    /// the shortcuts editor overlay, when open
    shortcuts: Option<ShortcutsState>,
    /// last seen atlas generation (a reset schedules a healing redraw)
    atlas_generation: u32,
    /// Ctrl+wheel zoom, in points on top of the configured size.
    font_delta: f32,
    renderer_building: bool,
    /// Last High Contrast / text-size read. The renderer in flight was
    /// built from `inflight_a11y`; a change during the build is chased.
    a11y: a11y::A11ySnapshot,
    inflight_a11y: a11y::A11ySnapshot,
    /// the last rectangle the window had while NOT maximized — what a
    /// maximized window restores down to, and what the session saves
    normal_geom: Option<WindowGeom>,
    /// Physical keys whose press never reached the PTY. The matching release
    /// must not either: a TUI that asked for key-up events would otherwise
    /// see a release whose press it never got. Copy clears the selection
    /// before the key comes up, and a chord can open a panel, so this is
    /// recorded at press time rather than re-derived when the key is released.
    keys_held_away: Vec<winit::keyboard::PhysicalKey>,
    /// BAYAN_PASTE's text, waiting for the first renderer: a right click
    /// needs cell metrics to land on a pane.
    debug_paste: Option<String>,
    /// `BAYAN_MENU`'s value, waiting for the same.
    debug_menu: Option<String>,
    /// `BAYAN_SPELL`: open the menu on a marked word, or correct this many.
    debug_spell: Option<DebugSpell>,
    /// `BAYAN_COMPLETE`: press Tab once this is what stands at the prompt.
    debug_complete: Option<String>,
    /// `BAYAN_OUTPUT_LINES`: the query to list the output with, and when to
    /// look again whether there is any.
    debug_output: Option<(String, Instant)>,
    /// A Tab in cmd that is not answered yet.
    tab_wait: Option<TabWait>,
    /// `BAYAN_TAP`: keys still to deliver through `type_key`.
    tap: Option<TapPlan>,
    /// Last PTY read on any pane. The tap waits for this to sit still.
    last_pty: Option<Instant>,
    /// `BAYAN_IDLE_BUSY`: a background tab is kept busy for the minimized probe.
    idle_busy: bool,
    /// When the next busy-tab pump is due.
    busy_at: Option<Instant>,
    /// `--cwd`'s folder, already gated, until the first tab opens in it.
    /// `#45`: with saved tabs restored, they come back first and this folder
    /// opens as the active extra tab.
    start_dir: Option<String>,
    /// `--new-window`: the saved tabs belong to another window.
    new_window: bool,
    /// this window's entry in session.json
    session_file: session_file::Window,
    /// UI Automation adapter. `None` until the window exists. The first
    /// client turns it on for the rest of the session on Windows.
    reader: Option<accesskit_winit::Adapter>,
    /// Set when a client has asked for the tree. Before that, redraws do
    /// not stamp or build. After that, [`screen_reader::TreePace`] decides.
    reader_seen_client: bool,
    /// Bumped when pane text changes without the cursor or the selection
    /// necessarily moving (a PTY chunk, a relayout).
    reader_gen: u64,
    reader_pace: screen_reader::TreePace,
    /// The tooltip a frame was already asked for, by its `since`.
    tip_asked: Option<Instant>,
    /// When the last frame was started, and whether it may show a busy dot.
    drew_at: Option<Instant>,
    dot_on: bool,
    /// a command's countdown moved at the last look
    countdown_on: bool,
    /// Trailing tree build, when a stamp changed inside the 10 Hz window.
    reader_tree_at: Option<Instant>,
    /// Epoch for the announcer's millisecond clock.
    reader_origin: Instant,
    /// When the held output burst may be spoken. `about_to_wait` wakes then.
    reader_deadline: Option<Instant>,
    reader_gate: screen_reader::OutputGate,
    /// Document text last given to the tree. Held still across a flood.
    reader_bodies: Vec<screen_reader::PaneItem>,
    /// Focused pane the gate is diffing. A change resets the gate.
    reader_pane: Option<u64>,
    /// Last command line seen while it was running, for the finish sentence.
    reader_cmd: String,
    /// Number of the finish already observed. A new number is a new finish.
    reader_mark: Option<u64>,
    /// The mark present when a reader first looked is not announced.
    reader_mark_ready: bool,
    /// Last live-region name. Unchanged text does not raise another event.
    reader_live: Option<String>,
    /// Vim count prefix accumulated in copy mode (`5j`, `3w`). 0 = none.
    copy_count: usize,
    /// Compiled output triggers (notify-only). Empty = feature off.
    triggers: trigger::TriggerSet,
    /// Directory visits for the palette's frecency rows. Loaded at startup
    /// and written at quit; tests never touch the user's home directory.
    frecency: frecency::Frecency,
    /// Earlier commands, and the one suggested while typing.
    history: suggest::History,
    git: git_refs::GitRefs,
    /// This window's clipboard paste history. Persisted only when the
    /// config says so; an elevated window neither loads nor saves it.
    paste_history: paste::History,
    /// The SFTP file browser, while one is open. `sftp_gen` drops replies
    /// from runs the browser has moved past.
    sftp: Option<SftpBrowser>,
    sftp_gen: u64,
    /// The open workspace project search, while one is running. `project_gen`
    /// drops batches from walks the query has moved past.
    project: Option<ProjectState>,
    project_gen: u64,
    /// Automatic SSH retry budget per command line; a minute of stable
    /// connection resets it (`ssh::ssh_exit_choice`).
    ssh_reconnects: std::collections::HashMap<String, u32>,
    /// Running port forwards, each a contained `ssh -N` child.
    forwards: Vec<ForwardRun>,
    ask_server: Option<askpass::Server>,
    asks: askpass::Asks,
    /// Input methods are off while ssh's question is up.
    ime_off: bool,
    /// Last directory folded in, so a prompt that re-reports the same cwd is
    /// not counted as another visit.
    frecency_last: Option<String>,
    /// The SSH identity (`-i`) chosen from the picker for the next
    /// connection. `Default` uses the agent / `~/.ssh/config` keys.
    ssh_identity: ssh::IdentityChoice,
    /// Resolved `-p` profile for the first tab (and the tabs opened after
    /// it, matching the previous command-line behavior). `None` keeps the
    /// configured shell. Ignored when `start_command` is set.
    start_profile: Option<shells::Shell>,
    /// `--maximized`: the first window opens maximized over any saved size.
    start_maximized: bool,
    /// argv after `--`. When set, that program is the tab's process.
    start_command: Option<Vec<String>>,
    /// This process token is elevated. Session restore and `config.shell`
    /// are not consulted: both are files a standard user can write.
    elevated: bool,
    /// Replaces the window content rect in tests, so `locate` and the
    /// wakeup path can run without a real window.
    #[cfg(test)]
    test_content: Option<render::Rect>,
    /// Watches config.json. A panel save tells it to ignore that write.
    config_watch: config_watch::ConfigWatcher,
    /// Which config the in-flight renderer build captured, and which one
    /// the session wants. A reload during a build is finished when that
    /// build lands.
    config_build: config_watch::RendererSlot,
    /// Parse error, or the list of settings that wait for a new pane.
    config_notice: Option<ConfigNotice>,
    /// Windows' promise not to sleep, while some pane's wish holds.
    awake: Option<awake::Hold>,
}

/// What a reload does to the session. The watcher's plan is not kept:
/// `plan` is `diff(live, merged)`.
struct ReloadDecision {
    config: config::UserConfig,
    load_error: Option<String>,
    plan: config_watch::ApplyPlan,
    deferred: Vec<config_watch::DeferredSetting>,
    /// Notice when the file overrode a value the open panel had edited.
    replaced: Option<String>,
}

fn decide_reload(
    live: &config::UserConfig,
    panel_open: bool,
    msg: config_watch::ReloadMsg,
) -> ReloadDecision {
    match msg {
        config_watch::ReloadMsg::Rejected { error } => ReloadDecision {
            config: live.clone(),
            load_error: Some(error),
            plan: config_watch::ApplyPlan::default(),
            deferred: Vec::new(),
            replaced: None,
        },
        config_watch::ReloadMsg::Applied { config, base, .. } => {
            // File fields that moved since `base` win. Everything else stays
            // as the panel left it. The plan is then live versus that merge,
            // not live versus the raw file and not the watcher's disk diff.
            let (merged, overrode) = config_watch::merge_reload(&base, live, &config);
            let (plan, deferred) = plan_against_live(live, &merged);
            let replaced = open_panel_file_notice(panel_open && overrode, live, &merged);
            ReloadDecision {
                config: merged,
                load_error: None,
                plan,
                deferred,
                replaced,
            }
        }
    }
}

/// Bytes to write, or the load error that blocks the save. A missing file
/// is not a load error: the caller can recreate config.json.
fn save_bytes(load_error: &Option<String>, config: &config::UserConfig) -> Result<Vec<u8>, String> {
    if let Some(error) = load_error {
        return Err(error.clone());
    }
    config::encode(config).map_err(|error| error.to_string())
}

/// How an external reload meets an open settings panel.
///
/// `plan_against_live` is `diff(live, merged)`. It must stay that
/// comparison: diffing the raw file against itself, or the live config
/// against the raw file, either rebuilds a font the merge kept or skips
/// a font the file actually changed.
fn plan_against_live(
    live: &config::UserConfig,
    incoming: &config::UserConfig,
) -> (config_watch::ApplyPlan, Vec<config_watch::DeferredSetting>) {
    config_watch::diff(live, incoming)
}

/// Set when the open panel had edited a field and the file changed that
/// same field to something else. The file's value is the one kept.
fn open_panel_file_notice(
    panel_open: bool,
    live: &config::UserConfig,
    incoming: &config::UserConfig,
) -> Option<String> {
    if panel_open && live != incoming {
        Some(
            tr(
                "تغيّر ملف الإعدادات قيمة عدّلتها اللوحة، فصارت قيمة الملف هي المعتمدة.",
                "The settings file changed a value the panel had edited, so the file's value is now in effect.",
            )
            .to_string(),
        )
    } else {
        None
    }
}

fn reload_notice(
    replaced: Option<String>,
    deferred: &[config_watch::DeferredSetting],
) -> Option<ConfigNotice> {
    let later = config_watch::deferred_notice(deferred);
    let text = match (replaced, later) {
        (Some(replaced), Some(later)) => format!("{replaced} {later}"),
        (Some(text), None) | (None, Some(text)) => text,
        (None, None) => return None,
    };
    Some(ConfigNotice {
        text,
        until: Some(Instant::now() + std::time::Duration::from_secs(8)),
    })
}

impl App {
    /// The only `App { ... }` in the crate. `run` and the tests both call
    /// this, so a new field is added here and nowhere else. A test that
    /// needs a different size or id counter changes that field afterwards.
    /// It must not write its own struct literal: another branch's new field
    /// would then be missing, and the tests would fail to build with no
    /// textual conflict.
    pub(crate) fn new(
        proxy: EventLoopProxy<UserEvent>,
        config: config::UserConfig,
        config_load_error: Option<String>,
        start_dir: Option<String>,
    ) -> Self {
        let keymap = keybinds::effective_map(&config);
        // no thread and no file: `run` swaps in the real watcher, and a
        // test never watches `~/.bayan`
        let triggers = trigger::TriggerSet::compile(&config.triggers);
        let config_watch = config_watch::ConfigWatcher::idle(config.clone());
        let config_build = config_watch::RendererSlot::new(config.clone());
        #[cfg(not(test))]
        let frecency = load_frecency();
        #[cfg(test)]
        let frecency = frecency::Frecency::default();
        // `run` loads the persisted history once elevation is known.
        // The saved layouts too: they hold commands.
        let paste_history = paste::History::default();
        Self {
            posh: None,
            last_toast: None,
            mru: mru::Mru::new(),
            groups: groups::Groups::new(),
            spawn_group: None,
            closed_tabs: Vec::new(),
            saving_picture: false,
            palette: None,
            speller: spell::Speller::default(),
            side: side::Side::default(),
            menu_word: None,
            card_shown: None,
            right_paste: None,
            spell_fix: None,
            theme_preview: None,
            detected_shells: Vec::new(),
            shell_profiles: Vec::new(),
            shell_profiles_ready: false,
            startup_pending: true,
            last_strip_click: None,
            proxy,
            window: None,
            gpu: None,
            warm_gpu: None,
            renderer: None,
            tabs: Vec::new(),
            active: 0,
            next_id: 0,
            size: TermSize {
                cols: 110,
                rows: 32,
            },
            modifiers: ModifiersState::default(),
            first_frame: false,
            first_output: false,
            last_frame: Vec::new(),
            last_frame_size: None,
            frame_verts: Vec::new(),
            frame_sprites: Vec::new(),
            cursor_pos: PhysicalPosition::new(0.0, 0.0),
            ime_spot: None,
            ime_area_reset: false,
            mouse: mouse::Route::default(),
            sel_pane: None,
            drag_anchor: None,
            drag_divider: None,
            tab_drag: None,
            pane_swap: None,
            bars: scrollbar::Bars::default(),
            cockpit: false,
            cockpit_sel: 0,
            pending_paste: None,
            pending_close: None,
            swallow_guard_release: false,
            link_hover: None,
            blocked_link: None,
            link_cache: link::SpanCache::default(),
            last_input: Instant::now(),
            blink_drawn_on: true,
            occluded: std::cell::Cell::new(false),
            minimized: std::cell::Cell::new(false),
            hidden: std::cell::Cell::new(false),
            kept: false,
            settings: None,
            settings_query: String::new(),
            settings_focus: None,
            settings_hover: None,
            settings_menu: None,
            composition_transparent: false,
            opacity_restart_noticed: false,
            menu_can_paste: false,
            focused: false,
            clicks: ClickTracker::new(),
            wheel_accum: 0.0,
            smooth: std::collections::HashMap::new(),
            smooth_at: None,
            pace: pace::Pacer::default(),
            alt_seen: std::collections::HashMap::new(),
            search: None,
            hints: None,
            macros: copymode::Macros::default(),
            macro_await: None,
            layouts: Vec::new(),
            clipboard: None,
            auto_follow: true,
            claude_manual: false,
            image_budget: Arc::new(images::ImageBudget::new(config.images.limits())),
            json_config: config.clone(),
            lua_plugins: lua_host::PluginSet::default(),
            lua_pending: Vec::new(),
            lua_skipped: Vec::new(),
            lua_send_queue: std::collections::VecDeque::new(),
            lua_errors: Vec::new(),
            lua_notice: None,
            approve_not_before: None,
            config,
            config_load_error,
            startup_error: None,
            keymap,
            ctl_served: false,
            shortcuts: None,
            atlas_generation: 0,
            font_delta: 0.0,
            renderer_building: false,
            normal_geom: None,
            keys_held_away: Vec::new(),
            debug_paste: None,
            debug_menu: None,
            debug_spell: None,
            debug_complete: None,
            debug_output: None,
            tab_wait: None,
            tap: None,
            last_pty: None,
            idle_busy: false,
            busy_at: None,
            start_dir,
            new_window: false,
            session_file: session_file::Window::new(),
            start_profile: None,
            start_maximized: false,
            start_command: None,
            elevated: false,
            #[cfg(test)]
            test_content: None,
            config_watch,
            config_build,
            config_notice: None,
            awake: None,
            mux_client: None,
            a11y: a11y::A11ySnapshot::neutral(),
            inflight_a11y: a11y::A11ySnapshot::neutral(),
            reader: None,
            reader_seen_client: false,
            reader_gen: 0,
            reader_pace: screen_reader::TreePace::default(),
            tip_asked: None,
            drew_at: None,
            dot_on: false,
            countdown_on: false,
            reader_tree_at: None,
            reader_origin: Instant::now(),
            reader_deadline: None,
            reader_gate: screen_reader::OutputGate::default(),
            reader_bodies: Vec::new(),
            reader_pane: None,
            reader_cmd: String::new(),
            reader_mark: None,
            reader_mark_ready: false,
            reader_live: None,
            copy_count: 0,
            triggers,
            frecency,
            history: suggest::History::default(),
            git: git_refs::GitRefs::default(),
            paste_history,
            sftp: None,
            sftp_gen: 0,
            project: None,
            project_gen: 0,
            ssh_reconnects: std::collections::HashMap::new(),
            forwards: Vec::new(),
            ask_server: None,
            asks: askpass::Asks::default(),
            ime_off: false,
            frecency_last: None,
            ssh_identity: ssh::IdentityChoice::Default,
        }
    }

    /// Ask winit for one frame.
    ///
    /// Every paint goes through here (heal retries included). A window that
    /// is occluded, minimized, or hidden does not get `Window::request_redraw`
    /// and does not enter `redraw`. The grid, the bell, and the title are
    /// already updated by the caller. Showing the window again is what
    /// asks for the frame: `set_occluded(false)`, a non-zero resize, and
    /// `reveal_window` each call this once they are showing.
    fn request_redraw(&self) {
        if !matches!(gate_paint(self.shown(), true), PaintGate::Redraw) {
            return;
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// The window is on screen. Before the first present the real window is
    /// still hidden on purpose, and this stays true so that frame can land.
    /// After it, a 0×0 size, the iconic bit, or `is_visible() == false`
    /// latches minimized or hidden. Those latches are cleared by the
    /// restore path, not here — a minimize that has not reached
    /// `IsIconic` yet must not be undone by a stale query.
    fn shown(&self) -> bool {
        if self.occluded.get() {
            return false;
        }
        self.observe_window();
        window_paints(false, self.minimized.get(), self.hidden.get())
    }

    fn observe_window(&self) {
        if !self.first_frame {
            return;
        }
        let Some(w) = &self.window else {
            return;
        };
        let size = w.inner_size();
        let empty = size.width == 0 || size.height == 0;
        if minimized_now(empty, w.is_minimized()) {
            self.minimized.set(true);
        }
        if w.is_visible() == Some(false) {
            self.hidden.set(true);
        }
    }

    /// The OS reports a restored window (real size, not iconic) after we
    /// had latched minimized. One paint, and only when nothing else is
    /// still hiding the window.
    fn release_minimized_if_restored(&self) {
        if !self.first_frame || !self.minimized.get() {
            return;
        }
        let Some(w) = &self.window else {
            return;
        };
        let size = w.inner_size();
        let empty = size.width == 0 || size.height == 0;
        if !minimized_cleared(empty, w.is_minimized()) {
            return;
        }
        // The flag was set, so the window was not showing. Clearing it
        // paints only when occlusion and quake-hide are clear too.
        self.minimized.set(false);
        if window_paints(self.occluded.get(), false, self.hidden.get()) {
            self.request_redraw();
        }
    }

    /// Quake summon and the toast click: the window is being put on screen.
    fn reveal_window(&mut self) {
        self.set_kept(false);
        self.hidden.set(false);
        self.minimized.set(false);
        self.occluded.set(false);
        if let Some(w) = &self.window {
            w.set_visible(true);
            w.set_minimized(false);
            w.focus_window();
        }
        self.apply_opacity();
        self.request_redraw();
    }

    fn set_occluded(&self, occluded: bool) {
        let was_shown = self.flags_shown();
        self.occluded.set(occluded);
        if became_shown(was_shown, self.flags_shown()) {
            self.request_redraw();
        }
    }

    fn flags_shown(&self) -> bool {
        window_paints(self.occluded.get(), self.minimized.get(), self.hidden.get())
    }

    /// A pane of the tab that is on screen. Background tabs are not.
    fn pane_on_active_tab(&self, id: u64) -> bool {
        self.find_pane(id).is_some_and(|(ti, _)| ti == self.active)
    }

    /// Re-read High Contrast and the text-size slider. A real change
    /// rebuilds the renderer so chrome colors and font metrics update
    /// without a restart. An unrelated `WM_SETTINGCHANGE` (a wallpaper,
    /// a policy) that leaves both values alone does not rebuild.
    fn reload_a11y(&mut self) {
        let next = a11y::read_snapshot();
        if next == self.a11y {
            return;
        }
        self.a11y = next;
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// The GPU takes the window over from the processor (`screen`). If it does
    /// not open, or would only be the processor again, nothing changes.
    fn raise_gpu(&mut self) {
        use std::sync::mpsc::TryRecvError;
        if !self.gpu.as_ref().is_some_and(screen::Screen::is_software) {
            return;
        }
        let Some(window) = self.window.clone() else {
            return;
        };
        let warm = match self.warm_gpu.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(warm)) => warm,
            Some(Err(TryRecvError::Disconnected)) => None,
            Some(Err(TryRecvError::Empty)) | None => return,
        };
        self.warm_gpu = None;
        let px = window.inner_size();
        #[cfg(windows)]
        if let Some(screen::Screen::Software(software)) = self.gpu.as_mut() {
            software.release();
        }
        match gpu::Gpu::new(window, px.width, px.height, false, warm) {
            Ok(gpu) if !gpu.by_processor() => {
                crate::prof::mark("gpu took over");
                self.gpu = Some(screen::Screen::Gpu(Box::new(gpu)));
            }
            refused => {
                match refused {
                    // its surface goes first: a window has room for one
                    Ok(gpu) => drop(gpu),
                    Err(error) => {
                        eprintln!("bayan: no graphics adapter, drawing without one: {error}")
                    }
                }
                #[cfg(windows)]
                if let Some(screen::Screen::Software(software)) = self.gpu.as_mut() {
                    software.resume();
                }
            }
        }
        self.last_frame_size = None;
        if self.shown() {
            self.redraw();
        }
    }

    /// The driver took the GPU away. An opaque window goes back to the
    /// processor, which asks for a GPU again when frames get dear; one that
    /// needs a GPU opens another.
    fn replace_lost_gpu(&mut self) {
        // its surface goes first: a window has room for one
        self.gpu = None;
        self.last_frame_size = None;
        let Some(window) = self.window.clone() else {
            return;
        };
        let px = window.inner_size();
        let transparent = self.composition_transparent;
        if transparent || cfg!(not(windows)) || self.config.renderer.as_deref() == Some("gpu") {
            match gpu::Gpu::new(window, px.width, px.height, transparent, None) {
                Ok(gpu) => self.gpu = Some(screen::Screen::Gpu(Box::new(gpu))),
                Err(error) => eprintln!("bayan: the graphics adapter did not come back: {error}"),
            }
        }
        #[cfg(windows)]
        if self.gpu.is_none() {
            // never the fast route: it starts by copying to the window, and
            // Windows ignores that once a GPU has shown a frame there
            self.gpu = self.hwnd().map(|h| {
                screen::Screen::Software(Box::new(screen::Software::new(
                    h, px.width, px.height, None,
                )))
            });
        }
        self.request_redraw();
    }

    /// (Re)build the renderer off-thread for the current scale, config and
    /// zoom. One build runs at a time. A newer config that arrives while
    /// it runs is kept by `config_build` and started from `RendererReady`.
    fn rebuild_renderer(&mut self) {
        scroll::apply_font_change(&mut self.smooth);
        self.config_build.note_wanted(&self.config);
        if self.renderer_building {
            return;
        }
        let Some(w) = &self.window else { return };
        if !self.config_build.try_begin(self.font_delta) {
            return;
        }
        self.renderer_building = true;
        let proxy = self.proxy.clone();
        let scale = w.scale_factor() as f32;
        let cfg = self.config_build.snapshot().clone();
        let delta = self.font_delta;
        let snap = self.a11y;
        self.inflight_a11y = snap;
        let first = (self.renderer.is_none()).then(|| w.inner_size().width as usize);
        std::thread::spawn(move || {
            let mut r = render::Renderer::with_a11y(scale, &cfg, delta, snap);
            if let Some(width) = first {
                r.warm(width);
            }
            let _ = proxy.send_event(UserEvent::RendererReady(Box::new(r)));
        });
    }

    // ---- settings panel ----

    /// Index of the active named theme in the gallery order (built-ins, then
    /// plugin themes). `None` while the user is on system/dark/light, so a
    /// mode word does not light a tile it does not name.
    fn active_theme(&self) -> Option<usize> {
        let name = self.config.theme.as_deref()?;
        if let Some(i) = render::THEMES.iter().position(|t| t.name == name) {
            return Some(i);
        }
        plugins::registry()
            .themes
            .iter()
            .position(|t| t.name == name)
            .map(|i| render::THEMES.len() + i)
    }

    /// Apply theme `idx` (copy its colors into the config), live.
    fn apply_theme(&mut self, idx: usize) {
        // one index into one list: built-ins first, then plugin themes. The
        // gallery draws from the same order, so tile N and theme N agree.
        let all = render::gallery();
        if let Some(t) = all.get(idx) {
            let builtin = render::THEMES.len();
            let name = if idx < builtin {
                render::THEMES[idx].name.to_string()
            } else {
                plugins::registry().themes[idx - builtin].name.clone()
            };
            self.remember(name, |c, v| c.theme = Some(v));
            self.remember(hex(t.bg), |c, v| c.bg = Some(v));
            self.remember(hex(t.fg), |c, v| c.fg = Some(v));
            self.remember(
                t.palette.iter().map(|&c| hex(c)).collect::<Vec<_>>(),
                |c, v| c.palette = Some(v),
            );
            self.push_colors();
        }
    }

    /// النظام / داكن / فاتح. Clears a named scheme and hand-set colours so
    /// the pair can show; that clear is the user's new choice.
    fn set_appearance(&mut self, choice: theme::ThemeChoice) {
        let theme = match choice {
            theme::ThemeChoice::System => None,
            theme::ThemeChoice::Dark => Some("dark".to_string()),
            theme::ThemeChoice::Light => Some("light".to_string()),
        };
        self.remember(theme, |c, v| {
            c.bg = None;
            c.fg = None;
            c.palette = None;
            c.theme = v;
        });
        self.push_colors();
    }

    /// Paint the colours `resolved_colors` names, and match the caption to them.
    fn push_colors(&mut self) {
        let colors = render::resolved_colors(&self.config);
        if let Some(r) = self.renderer.as_mut() {
            r.set_colors(colors.bg, colors.fg, colors.palette);
            // OSC 10/11 answer with what is on screen now
            term::set_query_colors(r.query_colors());
        }
        #[cfg(windows)]
        self.set_title_bar_dark(colors.title_bar_dark);
        self.request_redraw();
    }

    fn theme_surface(&self) -> theme::ThemeSurface {
        theme::ThemeSurface {
            colors: render::resolved_colors(&self.config),
            follows_system: render::follows_system_theme(&self.config),
        }
    }

    /// `ThemeChanged` while the preferred theme is unset. The registry
    /// DWORD wins; winit's light/dark is the fallback when the read fails.
    fn on_theme_changed(&mut self, winit_light: bool, registry: Option<u32>) {
        self.on_system_theme(theme_event_from(winit_light, registry));
    }

    /// A Windows theme signal. The tested `apply_event` decides the palette
    /// and the caption flag; an explicit scheme comes back unchanged.
    fn on_system_theme(&mut self, event: theme::SystemThemeEvent) {
        let after = self.theme_surface().apply_event(event);
        // a runtime sample: both documents carry it, neither writes it
        self.remember(Some(event.is_light()), |c, v| c.system_apps_light = v);
        if let Some(r) = self.renderer.as_mut() {
            r.set_colors(after.colors.bg, after.colors.fg, after.colors.palette);
            // a program that asks OSC 11 after the switch sees the new side
            term::set_query_colors(r.query_colors());
        }
        #[cfg(windows)]
        self.set_title_bar_dark(after.colors.title_bar_dark);
        self.request_redraw();
    }

    fn change_font_size(&mut self, delta: i32) {
        let s = render::clamp_font_points(
            self.config.font_size.unwrap_or(render::DEFAULT_FONT_SIZE) + delta as f32,
        );
        self.remember(s, |c, v| c.font_size = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    fn toggle_ligatures(&mut self) {
        let v = !self.config.ligatures.unwrap_or(true);
        self.remember(v, |c, v| c.ligatures = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    fn set_cursor_style(&mut self, s: config::CursorStyle) {
        self.remember(s.as_str().to_string(), |c, v| c.cursor_style = Some(v));
        self.request_redraw(); // read per-frame; no rebuild needed
    }

    fn toggle_blink(&mut self) {
        let on = !self.config.cursor_blink_on();
        self.remember(on, |c, v| c.cursor_blink = Some(v));
        self.last_input = Instant::now(); // preview the blink right away
        self.request_redraw();
    }

    /// Walk the scrollback presets. Applies to new tabs only (the universal
    /// terminal convention — live sessions keep their buffer).
    fn change_scrollback(&mut self, dir: i32) {
        let cur = self.config.scrollback_lines();
        let n = step_preset(&config::SCROLLBACK_STEPS, cur, dir) as u32;
        self.remember(n, |c, v| c.scrollback = Some(v));
        self.request_redraw();
    }

    fn toggle_copy_on_select(&mut self) {
        let on = !self.config.copy_on_select_on();
        self.remember(on, |c, v| c.copy_on_select = Some(v));
        self.request_redraw();
    }

    fn set_bell(&mut self, mode: config::BellMode) {
        self.remember(mode.as_str().to_string(), |c, v| c.bell = Some(v));
        if mode == config::BellMode::Sound {
            beep(); // preview the mode you just picked
        }
        self.request_redraw();
    }

    fn change_padding(&mut self, dir: i32) {
        let cur = self.config.padding_px() as u32;
        let n = step_preset(&config::PADDING_STEPS, cur, dir);
        self.remember(n, |c, v| c.padding = Some(v));
        self.relayout_active(); // pane rects (and PTY sizes) follow the inset
        self.request_redraw();
    }

    fn change_opacity(&mut self, dir: i32) {
        let cur = (self.config.opacity_level() * 100.0).round() as u32;
        let n = step_preset(&config::OPACITY_STEPS, cur, dir) as f32 / 100.0;
        self.remember(n, |c, v| c.opacity = Some(v));
        self.apply_opacity();
        self.request_redraw();
    }

    /// Wheel speed presets (percent of the historical three lines a notch).
    /// Read per wheel event, so no rebuild — the next notch already uses it.
    fn change_wheel_speed(&mut self, dir: i32) {
        let cur = (self.config.wheel_multiplier() * 100.0).round() as u32;
        let n = step_preset(&config::WHEEL_SPEED_STEPS, cur, dir);
        self.remember(n as f32 / 100.0, |c, v| c.scroll.wheel_multiplier = Some(v));
        self.request_redraw();
    }

    /// Trim trailing whitespace on copy, independent of `copy.clean`.
    fn toggle_copy_trim_trailing(&mut self) {
        let on = !self.config.copy_trim_trailing_on();
        self.remember(on, |c, v| c.copy_trim_trailing = Some(v));
        self.request_redraw();
    }

    /// The paste confirm-card character limit. Read per paste, so no rebuild.
    fn change_paste_warn(&mut self, dir: i32) {
        let cur = self.config.paste_warn_chars() as u32;
        let n = step_preset(&config::PASTE_WARN_STEPS, cur, dir);
        self.remember(n, |c, v| c.paste_warn_chars = Some(v));
        self.request_redraw();
    }

    /// Inactive-pane dim strength. The renderer stores it, so a change
    /// rebuilds (the same path ligatures and the cursor trail use).
    fn change_inactive_dim(&mut self, dir: i32) {
        let cur = self.config.inactive_dim_alpha();
        let n = step_preset(&config::INACTIVE_DIM_STEPS, cur, dir);
        self.remember(n, |c, v| c.inactive_dim = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Where a new tab lands: after the current tab, or appended at the end.
    fn set_new_tab_position(&mut self, after_current: bool) {
        let v = if after_current {
            "after_current"
        } else {
            "end"
        };
        self.remember(v.to_string(), |c, v| c.new_tab_position = Some(v));
        self.request_redraw();
    }

    /// Keep the window topmost. Applied live through SetWindowPos; never
    /// touches opacity or the layered window.
    fn toggle_always_on_top(&mut self) {
        let on = !self.config.always_on_top_on();
        self.remember(on, |c, v| c.always_on_top = Some(v));
        self.apply_always_on_top();
        self.request_redraw();
    }

    /// How the first window opens. Read once at creation, so this saves the
    /// choice for the next launch (F11 still toggles fullscreen live).
    fn set_on_close(&mut self, on: keep::OnClose) {
        self.remember(on.as_str().to_string(), |c, v| c.on_close = Some(v));
        self.request_redraw();
    }

    fn set_startup_mode(&mut self, mode: config::StartupMode) {
        self.remember(mode.as_str().to_string(), |c, v| c.startup_mode = Some(v));
        self.request_redraw();
    }

    /// Bar/underline cursor thickness percent. Renderer-stored, so rebuild.
    fn change_cursor_thickness(&mut self, dir: i32) {
        let cur = self.config.cursor_thickness_pct();
        let n = step_preset(&config::CURSOR_THICK_STEPS, cur, dir);
        self.remember(n, |c, v| c.cursor_thickness = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Split-pane border thickness. Renderer-stored, so a change rebuilds.
    fn change_pane_border(&mut self, dir: i32) {
        let cur = self.config.pane_border_px();
        let n = step_preset(&config::PANE_BORDER_STEPS, cur, dir);
        self.remember(n, |c, v| c.pane_border = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// The unfocused-pane cursor: a hollow outline, or nothing (the default).
    /// Renderer-stored, so a change rebuilds.
    fn set_unfocused_cursor(&mut self, hollow: bool) {
        let v = if hollow { "hollow" } else { "none" };
        self.remember(v.to_string(), |c, v| c.unfocused_cursor = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Middle-click paste: read live from config by the input path.
    fn toggle_middle_click_paste(&mut self) {
        let on = !self.config.middle_click_paste_on();
        self.remember(on, |c, v| c.middle_click_paste = Some(v));
        self.request_redraw();
    }

    /// Hide-mouse-on-typing: read live from config by the input path.
    fn toggle_hide_mouse_on_typing(&mut self) {
        let on = !self.config.hide_mouse_on_typing_on();
        self.remember(on, |c, v| c.hide_mouse_on_typing = Some(v));
        // turning it off brings a hidden pointer back immediately
        if !on {
            if let Some(w) = self.window.as_ref() {
                w.set_cursor_visible(true);
            }
        }
        self.request_redraw();
    }

    /// The fast route to the desktop. A window keeps the route it opened with
    /// (`screen::Card`), so the switch says when it applies.
    fn toggle_fast_screen(&mut self) {
        let on = !self.config.fast_screen();
        self.remember(on, |c, v| c.renderer = v.then(|| "fast".to_string()));
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            toast::show(
                h,
                tr("كتابة أسرع، ذاكرة أكثر", "Faster typing, more memory"),
                tr("يُطبَّق بعد إعادة التشغيل", "Applies after restart"),
            );
        }
        self.request_redraw();
    }

    /// Bold-as-bright: renderer-stored, so a change rebuilds.
    fn toggle_bold_as_bright(&mut self) {
        let on = !self.config.bold_as_bright_on();
        self.remember(on, |c, v| c.bold_as_bright = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Minimum contrast ratio. Stepped as ratio × 100 presets; renderer-stored,
    /// so a change rebuilds (and the contrast cache starts fresh).
    fn change_min_contrast(&mut self, dir: i32) {
        let cur = (self.config.min_contrast() * 100.0).round() as u32;
        let n = step_preset(&config::MIN_CONTRAST_STEPS, cur, dir);
        self.remember(n as f32 / 100.0, |c, v| c.min_contrast = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Alt-screen wheel scrolls the buffer; read live by the wheel router.
    fn toggle_alt_screen_scroll(&mut self) {
        let on = !self.config.alt_screen_scroll_on();
        self.remember(on, |c, v| c.alt_screen_scroll = Some(v));
        self.request_redraw();
    }

    /// Focus follows mouse; read live by the hover path.
    fn toggle_focus_follows_mouse(&mut self) {
        let on = !self.config.focus_follows_mouse_on();
        self.remember(on, |c, v| c.focus_follows_mouse = Some(v));
        self.request_redraw();
    }

    /// Startup grid columns. Applies to the next fresh launch (the window is
    /// already sized); no live resize.
    fn change_startup_cols(&mut self, dir: i32) {
        let cur = self.config.startup_cols.unwrap_or(110) as u32;
        let n = step_preset(&config::STARTUP_COLS_STEPS, cur, dir);
        self.remember(n as u16, |c, v| c.startup_cols = Some(v));
        self.request_redraw();
    }

    /// Startup grid rows. Applies to the next fresh launch.
    fn change_startup_rows(&mut self, dir: i32) {
        let cur = self.config.startup_rows.unwrap_or(32) as u32;
        let n = step_preset(&config::STARTUP_ROWS_STEPS, cur, dir);
        self.remember(n as u16, |c, v| c.startup_rows = Some(v));
        self.request_redraw();
    }

    /// Tab title mode segment: 0 folder, 1 command, 2 shell. Renames every tab.
    fn set_tab_title_mode(&mut self, idx: usize) {
        let v = match idx {
            1 => "command",
            2 => "shell",
            _ => "dir",
        };
        self.remember(v.to_string(), |c, v| c.tab_title_mode = Some(v));
        for ti in 0..self.tabs.len() {
            self.refresh_tab_title(ti);
        }
        self.request_redraw();
    }

    /// Terminal line-height multiplier, stepped as percent presets.
    /// Renderer-stored, so a change rebuilds (the grid re-snaps to the new row height).
    fn change_line_height(&mut self, dir: i32) {
        let cur = (self.config.line_height() * 100.0).round() as u32;
        let n = step_preset(&config::LINE_HEIGHT_STEPS, cur, dir);
        self.remember(n as f32 / 100.0, |c, v| c.line_height = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// CSS-style bold weight. Renderer-stored, so a change rebuilds (the
    /// shaped-run cache starts fresh and re-shapes bold at the new weight).
    fn change_bold_weight(&mut self, dir: i32) {
        let cur = self.config.bold_weight() as u32;
        let n = step_preset(&config::BOLD_WEIGHT_STEPS, cur, dir);
        self.remember(n as u16, |c, v| c.bold_weight = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Digit shaping segment: 0 none, 1 arabic, 2 context. Renderer-stored,
    /// so a change rebuilds (display-only; the grid keeps logical digits).
    fn set_digit_shaping(&mut self, idx: usize) {
        let v = match idx {
            1 => "arabic",
            2 => "context",
            _ => "none",
        };
        self.remember(v.to_string(), |c, v| c.digit_shaping = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Scroll the open settings page by a screenful (dir = +1 down, -1 up).
    fn scroll_settings_page(&mut self, dir: i32) {
        if let Some(r) = self.renderer.as_mut() {
            let page = (r.settings_view_h - r.settings_rowh).max(r.settings_rowh);
            r.settings_scroll = (r.settings_scroll + dir * page).clamp(0, r.settings_scroll_max);
        }
        self.request_redraw();
    }

    /// Jump the settings row region to an absolute offset (clamped). Home
    /// passes 0; End passes i32::MAX to land on the last row.
    fn scroll_settings_to(&mut self, offset: i32) {
        if let Some(r) = self.renderer.as_mut() {
            r.settings_scroll = offset.clamp(0, r.settings_scroll_max);
        }
        self.request_redraw();
    }

    /// The cursor colour's display name: a preset's localized name, the
    /// theme default, or the raw hex for a hand-set colour.
    fn cursor_color_label(&self) -> String {
        let Some(rgb) = self.config.cursor_color_override() else {
            return tr("افتراضي", "Default").to_string();
        };
        let hex = format!("#{:02x}{:02x}{:02x}", rgb.0, rgb.1, rgb.2);
        config::CURSOR_COLOR_PRESETS
            .iter()
            .find(|(_, _, h)| h.is_some_and(|p| p.eq_ignore_ascii_case(&hex)))
            .map(|(en, ar, _)| tr(ar, en).to_string())
            .unwrap_or(hex)
    }

    /// The startup directory's display name: Default, Home, or the path.
    fn startup_dir_label(&self) -> String {
        match self.config.startup_dir.as_deref() {
            None => tr("افتراضي", "Default").to_string(),
            Some(p) => {
                if std::env::var("USERPROFILE").ok().as_deref() == Some(p) {
                    tr("المنزل", "Home").to_string()
                } else {
                    p.to_string()
                }
            }
        }
    }

    /// The startup-directory dropdown: Default, Home, the recent folders,
    /// and the current value if it is not already among them.
    fn startup_dir_choices(&self) -> Vec<String> {
        let mut v = vec![
            tr("افتراضي", "Default").to_string(),
            tr("المنزل", "Home").to_string(),
        ];
        for path in self.frecency.top(unix_now(), 12) {
            if !v.contains(&path) {
                v.push(path);
            }
        }
        if let Some(cur) = self.config.startup_dir.clone() {
            if !v.contains(&cur) {
                v.push(cur);
            }
        }
        v
    }

    /// HWND_TOPMOST / HWND_NOTOPMOST from `always_on_top`. Size, position and
    /// activation are left alone (SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE).
    #[cfg(windows)]
    fn apply_always_on_top(&self) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        };
        let Some(hwnd) = self.hwnd() else { return };
        let insert_after = if self.config.always_on_top_on() {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        // SAFETY: hwnd is this window's live handle from self.hwnd(); the
        // SWP flags leave the rectangle and activation untouched, and the
        // zero x/y/cx/cy are ignored under SWP_NOMOVE | SWP_NOSIZE.
        unsafe {
            SetWindowPos(
                hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    #[cfg(not(windows))]
    fn apply_always_on_top(&self) {}

    /// Window opacity via the layered-window alpha (whole window, text
    /// included — per-pixel background alpha needs a transparent swapchain,
    /// which DX12 flip-model doesn't offer wgpu today).
    /// The window's Win32 handle (tray icon, toasts, layered alpha).
    #[cfg(windows)]
    fn hwnd(&self) -> Option<windows_sys::Win32::Foundation::HWND> {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let w = self.window.as_ref()?;
        let RawWindowHandle::Win32(h) = w.window_handle().ok()?.as_raw() else {
            return None;
        };
        Some(h.hwnd.get() as _)
    }

    /// Show the letter of the interface language on the window, the taskbar
    /// button and the tray icon.
    fn apply_icon(&self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let letter = icon::Letter::of(lang::get());
        let (small, big) = icon::sizes();
        window.set_window_icon(letter.window_icon(small));
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowExtWindows;
            window.set_taskbar_icon(letter.window_icon(big));
            if let Some(h) = self.hwnd() {
                toast::set_icon(h, letter);
            }
        }
        #[cfg(not(windows))]
        let _ = big;
    }

    /// Close the window and leave its programs running. The tabs are written
    /// now, because a sign-out may leave no time for it later.
    fn keep_running(&mut self) {
        self.pending_close = None;
        self.abandon_mouse();
        // a failure raises its card, which is there when the window returns
        self.save_state();
        self.set_kept(true);
        self.hidden.set(true);
        if let Some(w) = &self.window {
            w.set_visible(false);
        }
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            toast::show(
                h,
                tr("بيان", "Bayan"),
                tr(
                    "برامجك ما تزال تعمل. افتح بيان لتعود إليها.",
                    "Your programs are still running. Open Bayan to return to them.",
                ),
            );
        }
    }

    /// The mark a new launch looks for, and the tray icon's hover text.
    fn set_kept(&mut self, kept: bool) {
        if self.kept == kept {
            return;
        }
        self.kept = kept;
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            keep::mark(h, kept);
        }
        self.refresh_tray_tip();
    }

    fn refresh_tray_tip(&self) {
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            let running = if self.kept {
                self.running_names()
            } else {
                Vec::new()
            };
            toast::set_tip(h, &keep::tray_tip(&running));
        }
    }

    /// What the tray icon and Windows asked of a window that may be hidden.
    #[cfg(windows)]
    fn poll_keep(&mut self, el: &ActiveEventLoop) {
        use std::sync::atomic::Ordering::Relaxed;
        if keep::SESSION_END_HIT.swap(false, Relaxed) {
            self.quit(el);
            return;
        }
        if keep::TASKBAR_MADE_HIT.swap(false, Relaxed) {
            if let Some(h) = self.hwnd() {
                toast::init(h, icon::Letter::of(lang::get()));
                self.refresh_tray_tip();
            }
        }
        let menu = keep::TRAY_MENU_HIT.swap(false, Relaxed);
        let hover = keep::TRAY_HOVER_HIT.swap(false, Relaxed);
        if !self.kept {
            return;
        }
        if hover {
            self.refresh_tray_tip();
        }
        let Some(h) = self.hwnd().filter(|_| menu) else {
            return;
        };
        let picked = keep::tray_menu(
            h,
            tr("فتح بيان", "Open Bayan"),
            tr("إيقاف البرامج والخروج", "Stop programs and quit"),
            lang::rtl(),
        );
        match picked {
            Some(keep::TrayPick::Show) => self.reveal_window(),
            Some(keep::TrayPick::Stop) => self.quit(el),
            None => {}
        }
    }

    /// The close card offers to keep the programs: the window's card, when
    /// the setting is "ask", and never for an administrator window.
    fn card_can_keep(&self) -> bool {
        matches!(self.pending_close, Some(CloseTarget::Window))
            && !self.elevated
            && self.config.on_close() == keep::OnClose::Ask
    }

    /// Remove the tray icon, persist the session, leave. Every exit path
    /// funnels here so no ghost icon lingers in the tray.
    fn quit(&mut self, el: &ActiveEventLoop) {
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            toast::remove(h);
        }
        #[cfg(not(test))]
        if elevate::may_write_bayan(self.elevated) {
            save_frecency(&self.frecency);
            save_paste_history(&self.config, &self.paste_history);
        }
        // tabs + cwds greet you tomorrow. An elevated window does not write
        // session.json: that file is the next launch's command list.
        if elevate::may_write_bayan(self.elevated) && !self.save_state() {
            // The window is about to close, so its error card cannot be seen.
            // An explicit save failure must be acknowledged before exit.
            if let Some(error) = &self.blocked_link {
                #[cfg(windows)]
                show_error_dialog(self.hwnd(), &error.reason, &error.shown);
                #[cfg(not(windows))]
                {
                    let _ = error;
                }
            }
        }
        self.session_file.let_go();
        // BAYAN-014: end every shell (and, through ConPTY, its console) now,
        // not whenever the process teardown gets to it
        for t in &mut self.tabs {
            for p in &mut t.panes {
                p.session.kill();
            }
        }
        el.exit();
    }

    fn resolve_close(&mut self, answer: keep::Answer, el: &ActiveEventLoop) {
        match (answer, self.pending_close.take()) {
            (keep::Answer::Keep, Some(CloseTarget::Window)) => self.keep_running(),
            (keep::Answer::Stop, Some(target)) => match target {
                CloseTarget::Pane(ti, pi) => self.remove_pane(ti, pi, el),
                CloseTarget::Tab(ti) => self.remove_tab(ti, el),
                CloseTarget::Beside { keep, after } => {
                    for ti in self.tabs_beside(keep, after).into_iter().rev() {
                        self.remove_tab(ti, el);
                    }
                    self.save_state();
                }
                CloseTarget::Window => self.quit(el),
            },
            _ => {}
        }
        self.request_redraw();
    }

    #[cfg(windows)]
    fn apply_opacity(&mut self) {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(w) = &self.window else { return };
        let Ok(handle) = w.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return;
        };
        let _ = h;
        let level = self.config.opacity_level();
        if self.composition_transparent {
            // UI/UX 2a: only the terminal's sheet carries the alpha; chrome
            // and popups stay opaque (draw_frame).
            let alpha = (level * 255.0).round() as u8;
            if let Some(r) = self.renderer.as_mut() {
                r.content_alpha = alpha;
            }
            self.apply_backdrop();
            self.request_redraw();
            return;
        }
        // An opaque-created window cannot fade per-pixel: a layered fade
        // would ghost the chrome (the bug UI/UX 2a fixes). Transparency is
        // a creation-time decision, so say so once instead of fading.
        if level < 1.0 && !self.opacity_restart_noticed {
            self.opacity_restart_noticed = true;
            if let Some(h) = self.hwnd() {
                toast::show(
                    h,
                    tr("الشفافية", "Transparency"),
                    tr(
                        "تُطبَّق الشفافية بعد إعادة التشغيل",
                        "Transparency applies after restart",
                    ),
                );
            }
        }
    }

    /// UI/UX 2b: Mica behind the content on Win11; unsupported builds keep
    /// the plain per-pixel see-through (clean fallback, no blur).
    #[cfg(windows)]
    fn apply_backdrop(&self) {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(w) = &self.window else { return };
        let Ok(handle) = w.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return;
        };
        let hwnd = h.hwnd.get() as windows_sys::Win32::Foundation::HWND;
        // DWMWA_SYSTEMBACKDROP_TYPE = 38; 0 = none, 2 = mica, 3 = acrylic
        let value: u32 = if self.config.opacity_level() < 1.0 {
            2
        } else {
            0
        };
        // SAFETY: hwnd names our live top-level window for this whole call;
        // `value` is a readable u32, the size DWM expects for this attribute.
        unsafe {
            windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                hwnd,
                38,
                &value as *const u32 as *const core::ffi::c_void,
                4,
            );
        }
    }

    #[cfg(not(windows))]
    fn apply_opacity(&mut self) {}

    fn apply_window_frame(&self) {
        #[cfg(windows)]
        self.set_title_bar_dark(render::resolved_colors(&self.config).title_bar_dark);
    }

    #[cfg(windows)]
    fn set_title_bar_dark(&self, title_bar_dark: bool) {
        let Some(hwnd) = self.hwnd() else { return };
        use windows_sys::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
            DWMWCP_ROUND,
        };
        let dark = i32::from(title_bar_dark);
        let corner = DWMWCP_ROUND;
        // Windows 10 ignores unsupported corner preferences; the native
        // resize frame and shadow remain available there.
        // SAFETY: hwnd is this window's live handle from self.hwnd(). Each
        // pvAttribute points at a local i32 that outlives the call, and
        // cbAttribute is that i32's size, the type both attributes expect.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                (&dark as *const i32).cast(),
                std::mem::size_of_val(&dark) as u32,
            );
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&corner as *const i32).cast(),
                std::mem::size_of_val(&corner) as u32,
            );
        }
    }

    fn toggle_hide_bar(&mut self) {
        let on = !self.config.hide_single_tab_on();
        self.remember(on, |c, v| c.hide_single_tab = Some(v));
        self.relayout_active(); // the content area gains/loses the bar strip
        self.request_redraw();
    }

    fn toggle_confirm_close(&mut self) {
        let on = !self.config.confirm_close_on();
        self.remember(on, |c, v| c.confirm_close = Some(v));
        self.request_redraw();
    }

    fn toggle_notifications(&mut self) {
        let on = !self.config.notifications_on();
        self.remember(on, |c, v| c.notifications = Some(v));
        if on {
            // preview the toast you just turned on
            #[cfg(windows)]
            if let Some(h) = self.hwnd() {
                toast::show(
                    h,
                    tr("الإشعارات مفعّلة", "Notifications on"),
                    tr(
                        "هكذا يبدو إشعار اكتمال الأمر",
                        "This is how a finished-command notification looks",
                    ),
                );
            }
        }
        self.request_redraw();
    }

    /// Open the prompt picker. Each preview is one oh-my-posh subprocess (up
    /// to 3 s), so they render on a `bayan-posh` worker and stream in through
    /// `UserEvent::PoshPreview` (BAYAN-006). Only the featured themes and the
    /// selected one render on open (R-04): rendering a theme runs it, and a
    /// downloaded pack is ~100 files nobody asked to run. The rest render
    /// when highlighted. A burst keeps the newest highlight and reports the
    /// ones it skipped, so coming back asks again. Closing or reopening
    /// stops the worker.
    fn open_posh(&mut self) {
        if self.elevated {
            let (title, body) = elevate::prompt_picker_notice();
            self.blocked_link = Some(BlockedLink {
                reason: title.to_string(),
                shown: body.to_string(),
                confirm: None,
                is_app_error: true,
            });
            self.request_redraw();
            return;
        }
        use std::sync::atomic::Ordering;
        let names = posh::available();
        // Its themes stay on disk when it is removed. A list of styles that
        // cannot be drawn, or a command that does nothing, says neither.
        if names.is_empty() || posh::posh_exe().is_none() {
            let title = tr("لم يُعثر على oh-my-posh", "oh-my-posh was not found");
            self.report_error(title, "winget install JanDeDobbeleer.OhMyPosh");
            return;
        }
        let cur = posh::current();
        let sel = cur
            .and_then(|c| names.iter().position(|n| *n == c))
            .unwrap_or(0);
        let generation = POSH_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        // (row, theme, eager). Eager rows all render; highlight requests
        // collapse to the newest, so holding an arrow key does not queue a
        // subprocess per row passed over. Skipped highlights come back as
        // PoshDropped and their claims are cleared.
        let (tx, rx) = std::sync::mpsc::channel::<(usize, String, bool)>();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new()
            .name("bayan-posh".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut burst = vec![first];
                    while let Ok(next) = rx.try_recv() {
                        burst.push(next);
                    }
                    let (run, dropped) = collapse_posh_requests(burst);
                    if POSH_GENERATION.load(Ordering::SeqCst) != generation {
                        return; // the picker closed or reopened
                    }
                    if !dropped.is_empty()
                        && proxy
                            .send_event(UserEvent::PoshDropped(generation, dropped))
                            .is_err()
                    {
                        return; // the event loop is gone
                    }
                    for (i, name, _) in run {
                        if POSH_GENERATION.load(Ordering::SeqCst) != generation {
                            return; // the picker closed or reopened
                        }
                        let preview = posh::preview(&name);
                        if proxy
                            .send_event(UserEvent::PoshPreview(generation, i, preview))
                            .is_err()
                        {
                            return; // the event loop is gone
                        }
                    }
                }
            });
        let mut asked = vec![false; names.len()];
        for i in posh::eager_previews(&names, sel) {
            asked[i] = true;
            let _ = tx.send((i, names[i].clone(), true));
        }
        self.posh = Some(PoshPicker {
            previews: vec![None; names.len()],
            asked,
            names,
            sel,
            generation,
            work: tx,
        });
        self.request_redraw();
    }

    /// Ask the worker for the highlighted theme's preview, once.
    fn request_posh_preview(&mut self) {
        let Some(p) = self.posh.as_mut() else { return };
        let i = p.sel;
        let have = p.previews.get(i).is_some_and(Option::is_some);
        if !claim_posh_preview(&mut p.asked, have, i) {
            return;
        }
        let _ = p.work.send((i, p.names[i].clone(), false));
    }

    /// Close the picker and stop its preview worker.
    fn close_posh(&mut self) {
        POSH_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.posh = None;
    }

    fn posh_input(&mut self, event: &KeyEvent) {
        use winit::keyboard::{Key, NamedKey};
        let Some(p) = self.posh.as_mut() else { return };
        let n = p.names.len();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => self.close_posh(),
            Key::Named(NamedKey::ArrowDown) => {
                p.sel = keyroute::cycle(p.sel, 1, n);
                self.request_posh_preview();
            }
            Key::Named(NamedKey::ArrowUp) => {
                p.sel = keyroute::cycle(p.sel, -1, n);
                self.request_posh_preview();
            }
            Key::Named(NamedKey::Enter) => {
                let name = p.names[p.sel].clone();
                self.close_posh();
                if self.elevated {
                    let (title, body) = elevate::prompt_picker_notice();
                    self.blocked_link = Some(BlockedLink {
                        reason: title.to_string(),
                        shown: body.to_string(),
                        confirm: None,
                        is_app_error: true,
                    });
                } else {
                    match posh::set_theme(&name) {
                        Ok(()) => eprintln!("bayan: prompt theme set to {name} (new tabs)"),
                        Err(e) => eprintln!("bayan: prompt theme failed: {e}"),
                    }
                }
            }
            _ => {}
        }
        self.request_redraw();
    }

    /// Ctrl+Shift+P's palette: the search list. Every other mode goes through
    /// `open_palette_rows`, so it cannot open with two lists half-set.
    fn open_palette(&mut self, query: String) {
        let extras = self.default_palette_extras();
        self.open_palette_rows(PaletteMode::Search, query, extras);
    }

    /// Ctrl+Shift+I: jump across the whole session. Every row carries the
    /// tab title, pane command, running command (often the SSH host), and
    /// directory, so the ordinary palette filter can find any of them.
    fn open_quick_open(&mut self) {
        let mut rows = Vec::new();
        for (ti, tab) in self.tabs.iter().enumerate() {
            for (pi, pane) in tab.panes.iter().enumerate() {
                let command = if pane.command.is_empty() {
                    pane.session.shell()
                } else {
                    &pane.command
                };
                let running = pane.session.running_cmd();
                let cwd = pane.session.cwd().unwrap_or_default();
                let label = quick_open_label(
                    &tab_number(ti, pi, tab.panes.len()),
                    &tab.label(),
                    command,
                    &running,
                    &cwd,
                );
                rows.push((PaletteRow::QuickTab(ti, pi), label));
            }
        }
        self.open_palette_rows(PaletteMode::QuickOpen, String::new(), rows);
    }

    /// Ctrl+Shift+M: scrollback search across every tab and pane. Prefix the
    /// query with `re:` for a regular expression (`re:ERROR|FAIL`).
    fn open_global_search(&mut self) {
        self.open_palette_rows(PaletteMode::GlobalSearch, String::new(), Vec::new());
    }

    fn global_search_rows(&self, query: &str) -> Vec<(PaletteRow, String)> {
        let (needle, regex) = global_query_mode(query);
        if needle.is_empty() {
            return Vec::new();
        }
        let mut rows = Vec::new();
        for (ti, tab) in self.tabs.iter().enumerate() {
            for (pi, pane) in tab.panes.iter().enumerate() {
                let Some((_, preview)) = pane.session.search_peek(needle, regex) else {
                    continue;
                };
                rows.push((
                    PaletteRow::GlobalHit(ti, pi, needle.to_string(), regex),
                    format!(
                        "{} · {} — {}",
                        tab_number(ti, pi, tab.panes.len()),
                        tab.label(),
                        link::preview(&preview, 160)
                    ),
                ));
                if rows.len() >= 50 {
                    return rows;
                }
            }
        }
        rows
    }

    /// The extra rows the search palette appends to the built-ins.
    /// Open workspace project search rooted at the focused pane's folder.
    /// The root passes `accept_local_cwd` (no UNC/SMB), and the walk runs on
    /// a background thread; the palette only renders collected hits.
    fn open_project_search(&mut self) {
        let root = self
            .session()
            .and_then(|s| s.spawn_cwd())
            .map(std::path::PathBuf::from);
        let root = match root {
            Some(r) if project_search::root_ok(&r) => r,
            _ => {
                self.report_error(
                    tr("لا مجلد محلي للبحث", "No local folder to search"),
                    tr("افتح لوحة في مجلد أولًا", "Open a pane in a folder first"),
                );
                return;
            }
        };
        self.cancel_project_search();
        self.project = Some(ProjectState {
            root,
            query: String::new(),
            hits: Vec::new(),
            truncated: false,
            done: true,
            error: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        self.open_palette_rows(PaletteMode::ProjectSearch, String::new(), Vec::new());
    }

    /// Restart the background walk when the palette query changes. The old
    /// walk is cancelled and a new generation begins, so stale batches drop.
    fn sync_project_search(&mut self) {
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        if p.mode != PaletteMode::ProjectSearch {
            return;
        }
        let query = p.query.clone();
        let Some(state) = self.project.as_mut() else {
            return;
        };
        if state.query == query {
            return;
        }
        state
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.project_gen += 1;
        let gen = self.project_gen;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let root = state.root.clone();
        state.query = query.clone();
        state.hits.clear();
        state.truncated = false;
        state.error = None;
        state.cancel = cancel.clone();
        state.done = query.trim().is_empty();
        if let Some(p) = self.palette.as_mut() {
            p.rewind();
        }
        if query.trim().is_empty() {
            self.request_redraw();
            return;
        }
        let (pattern, kind) = project_search::query_mode(&query);
        let opts = project_search::Opts {
            root,
            pattern,
            kind,
            max_hits: project_search::MAX_HITS,
        };
        let proxy = self.proxy.clone();
        let spawned = project_search::run(opts, cancel, move |batch| {
            let _ = proxy.send_event(UserEvent::ProjectSearch { gen, batch });
        });
        if spawned.is_none() {
            if let Some(s) = self.project.as_mut() {
                s.done = true;
                s.error = Some(tr("تعذر بدء البحث", "Could not start the search").to_string());
            }
        }
        self.request_redraw();
    }

    /// Rows for the project-search mode: the collected hits, each opening
    /// `path:line:col` through the link route, plus a status line.
    fn project_search_rows(&self) -> Vec<(PaletteRow, String)> {
        let Some(state) = self.project.as_ref() else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        if let Some(err) = &state.error {
            rows.push((
                PaletteRow::SftpStatus(err.clone()),
                chrome_text(&format!("⚠ {err}")),
            ));
            return rows;
        }
        for hit in &state.hits {
            let full = state.root.join(&hit.path);
            let path = full.to_string_lossy().into_owned();
            let rel = hit.path.to_string_lossy();
            let label = format!("{}:{}:{}  {}", rel, hit.line, hit.col, hit.text);
            rows.push((
                PaletteRow::ProjectHit {
                    path,
                    line: hit.line,
                    col: hit.col,
                },
                chrome_text(&label),
            ));
        }
        if state.hits.is_empty() {
            let msg = if state.done {
                tr("لا نتائج", "No matches")
            } else {
                tr("يبحث…", "Searching…")
            };
            rows.push((PaletteRow::SftpStatus(msg.to_string()), chrome_text(msg)));
        } else if state.truncated {
            let msg = tr("نتائج أكثر — ضيّق البحث", "More matches — narrow the search");
            rows.push((PaletteRow::SftpStatus(msg.to_string()), chrome_text(msg)));
        }
        rows
    }

    /// A background batch arrived. A stale generation (the query moved on,
    /// or the search closed) is dropped without touching anything.
    fn apply_project_batch(&mut self, gen: u64, batch: project_search::Batch) {
        if gen != self.project_gen {
            return;
        }
        let Some(state) = self.project.as_mut() else {
            return;
        };
        if !batch.hits.is_empty() {
            state.hits.extend(batch.hits);
        }
        state.truncated = batch.truncated;
        if batch.done {
            state.done = true;
        }
        if batch.error.is_some() {
            state.error = batch.error;
            state.done = true;
        }
        self.request_redraw();
    }

    /// Stop the walk and forget the search. Bumping the generation drops any
    /// batch still in flight.
    fn cancel_project_search(&mut self) {
        if let Some(state) = self.project.as_ref() {
            state
                .cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.project = None;
        self.project_gen += 1;
    }

    fn default_palette_extras(&self) -> Vec<(PaletteRow, String)> {
        let links = self
            .session()
            .map(|session| session.palette_links())
            .unwrap_or_default();
        let mut extras =
            palette_extras(&self.shell_profiles, &links, &self.config.favorite_commands);
        extras.extend(self.frecency_rows());
        extras.extend(self.history_rows(20));
        extras.extend(self.issue_rows());
        for row in LIST_ROWS {
            let label = list_row_label(&row, lang::get()).unwrap_or_default();
            extras.push((row, label.to_string()));
        }
        // after "Open SSH": typing "ssh" and Enter connects, it does not
        // open the key list
        extras.push((
            PaletteRow::OpenSshIdentity,
            ssh_identity_label(&self.ssh_identity),
        ));
        if self.config.mux_enabled() {
            extras.push((PaletteRow::DetachSession, mux::label_detach().to_string()));
            extras.push((PaletteRow::OpenDetached, mux::label_reattach().to_string()));
        }
        let prefix = format!("{} — ", tr("السمة", "Theme"));
        extras.extend(theme_rows(self.active_theme(), &prefix));
        extras
    }

    /// Directories used often and recently, newest score first. Selecting
    /// one opens a tab there, the same as "new tab in the same directory"
    /// without remembering the path.
    fn frecency_rows(&self) -> Vec<(PaletteRow, String)> {
        self.frecency
            .top(unix_now(), 8)
            .into_iter()
            .map(|path| {
                let shown = chrome_text(&path);
                (
                    PaletteRow::OpenPath(path),
                    format!("{} — {shown}", tr("فتح مجلد", "Open folder")),
                )
            })
            .collect()
    }

    /// Finished commands from shell integration, deduplicated per host.
    /// A remote command is labelled with its host, which is what makes the
    /// list per host rather than one global history.
    fn history_rows(&self, most: usize) -> Vec<(PaletteRow, String)> {
        let mut seen = std::collections::HashSet::new();
        let mut rows = Vec::new();
        for tab in &self.tabs {
            for pane in &tab.panes {
                let pane_identity = pane.session.identity();
                for record in pane.session.recent_commands(most) {
                    let identity = if record.identity.is_empty() {
                        &pane_identity
                    } else {
                        &record.identity
                    };
                    let host = identity.label();
                    let key = format!("{host}\u{0}{}", record.command);
                    if !seen.insert(key) {
                        continue;
                    }
                    let label = if host.is_empty() {
                        tr("سجل", "History").to_string()
                    } else {
                        format!("{} · {host}", tr("سجل", "History"))
                    };
                    rows.push((
                        PaletteRow::HistoryCommand(record.command.clone()),
                        format!("{label} — {}", chrome_text(&record.command)),
                    ));
                    if rows.len() >= most {
                        return rows;
                    }
                }
            }
        }
        rows
    }

    /// Captured compiler/linter diagnostics from the active pane. A row with
    /// a location jumps to it through the link route; one without copies its
    /// label. The captured source line rides along as a preview. Never typed.
    /// Newest first, capped.
    fn issue_rows(&self) -> Vec<(PaletteRow, String)> {
        let Some(tab) = self.tabs.get(self.active) else {
            return Vec::new();
        };
        let Some(pane) = tab.panes.get(tab.focused) else {
            return Vec::new();
        };
        pane.issues
            .iter()
            .rev()
            .take(12)
            .map(|issue| {
                let mut label = format!("⚠ {}", chrome_text(&issue.label()));
                if let Some(preview) = &issue.preview {
                    label.push_str(&format!("  │ {}", chrome_text(preview)));
                }
                let row = match &issue.location {
                    Some(location) => PaletteRow::IssueJump(location.clone()),
                    None => PaletteRow::CopyText(issue.label()),
                };
                (row, label)
            })
            .collect()
    }

    /// The one constructor: mode, query, and the rows that mode lists. A child
    /// list passes its own rows; search passes `default_palette_extras`.
    fn open_palette_rows(
        &mut self,
        mode: PaletteMode,
        query: String,
        extras: Vec<(PaletteRow, String)>,
    ) {
        self.abandon_mouse();
        if mode != PaletteMode::ProjectSearch {
            self.cancel_project_search();
        }
        self.palette = Some(Palette {
            query,
            mode,
            sel: 0,
            extras,
            pressed: None,
            wheel: 0.0,
            first: 0,
            width: 0,
            under: None,
        });
        self.measure_menu();
        self.request_redraw();
    }

    /// The width a menu of these rows needs.
    fn menu_width_of(&mut self, rows: &[(PaletteRow, String)], quick: bool) -> i32 {
        let shapes = menu::shapes(rows, quick);
        let hints: Vec<String> = (rows.iter())
            .map(|(row, _)| row_shortcut(&self.keymap, row))
            .collect();
        let needs: Vec<_> = (rows.iter().zip(&hints).zip(shapes))
            .map(|(((row, label), hint), shape)| render::MenuNeed {
                label,
                hint,
                end: match row {
                    PaletteRow::Sub(_) => render::MenuEnd::Arrow,
                    PaletteRow::Theme(_) | PaletteRow::TabColor(Some(_)) => render::MenuEnd::Colors,
                    _ => render::MenuEnd::Nothing,
                },
                quick: shape == menu::Shape::Quick,
            })
            .collect();
        (self.renderer.as_mut()).map_or(0, |r| r.menu_width(&needs))
    }

    /// Make room for every row of the menu on top. Filtering does not narrow
    /// it, and shells found while it is open may widen it.
    fn measure_menu(&mut self) {
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        if p.mode.menu_anchor().is_none() {
            return;
        }
        let rows = self.rows_of(p, "");
        let quick = matches!(p.mode, PaletteMode::ContextMenu { .. });
        let width = self.menu_width_of(&rows, quick);
        if let Some(p) = self.palette.as_mut() {
            p.width = p.width.max(width);
        }
    }

    /// Open the menu a row holds, beside that row. By key it opens on its
    /// first row (the current theme, among themes); under the pointer nothing
    /// is chosen yet.
    fn open_submenu(&mut self, kind: menu::Sub, by_key: bool) {
        if self.palette.is_none() {
            return;
        }
        let current = self.active_theme();
        let rows = match kind {
            menu::Sub::Shells => {
                shell_menu_rows(&self.shell_profiles, &self.config.shell_program())
            }
            menu::Sub::History => menu::HISTORY
                .iter()
                .map(|&a| (PaletteRow::Builtin(a), a.label().to_string()))
                .collect(),
            menu::Sub::TabColors => menu::color_rows(),
            menu::Sub::Groups => {
                let groups: Vec<_> = (self.groups.iter())
                    .map(|g| (g.id, self.groups.label(g.id)))
                    .collect();
                group_rows(&groups, self.active_group())
                    .into_iter()
                    .filter(|(row, _)| matches!(row, PaletteRow::MoveToGroup(_)))
                    .collect()
            }
            menu::Sub::Themes => {
                let mut rows: Vec<_> = theme::APPEARANCE_SEGMENTS
                    .iter()
                    .map(|&c| (PaletteRow::Theme(ThemePick::Mode(c)), c.label().to_string()))
                    .collect();
                rows.push((PaletteRow::Separator, String::new()));
                rows.extend(theme_rows(current, ""));
                rows
            }
        };
        let width = self.menu_width_of(&rows, false);
        let Some(parent) = self.palette.as_ref() else {
            return;
        };
        let shown = self.rows_of(parent, &parent.query);
        let Some(layout) = self.geometry_of(parent, &shown) else {
            return;
        };
        let Some(&(_, row)) = layout.rows.iter().find(|(i, _)| *i == parent.sel) else {
            return;
        };
        let Some((r, w)) = self.renderer.as_ref().zip(self.window.as_ref()) else {
            return;
        };
        let size = w.inner_size();
        let (fw, fh) = (size.width as usize, size.height as usize);
        let (_, _, mw, mh) = r
            .menu_layout(fw, fh, &menu::shapes(&rows, false), 0, (0.0, 0.0), width)
            .card;
        let frame = (fw as i32, fh as i32);
        let (x, y) = menu::beside(layout.card, row, (mw, mh), frame, lang::rtl());
        let at = render::menu_anchor_for((x as f64, y as f64), mw);
        // on the theme in use, because the row it opens on is previewed
        let now = match current {
            Some(i) => Some(ThemePick::Named(i)),
            None => theme::appearance_highlight(&self.config).map(ThemePick::Mode),
        };
        let sel = if by_key {
            rows.iter()
                .position(|(r, _)| now.is_some_and(|now| *r == PaletteRow::Theme(now)))
                .unwrap_or(0)
        } else {
            MENU_NO_SEL
        };
        self.palette = Some(Palette {
            query: String::new(),
            mode: PaletteMode::SubMenu { at },
            sel,
            extras: rows,
            pressed: None,
            wheel: 0.0,
            first: 0,
            width,
            under: self.palette.take().map(Box::new),
        });
        self.keep_menu_row_in_view();
        self.request_redraw();
    }

    pub(crate) fn menu_fit<'a>(&self, shapes: &'a [menu::Shape]) -> Option<menu::Fit<'a>> {
        let (r, w) = self.renderer.as_ref().zip(self.window.as_ref())?;
        Some(r.menu_fit(w.inner_size().height as usize, shapes))
    }

    /// Scroll a long menu so the selected row is on screen.
    fn keep_menu_row_in_view(&mut self) {
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        let rows = self.palette_rows(&p.query);
        let shapes = menu::shapes(&rows, p.quick());
        let first = self.menu_fit(&shapes).map(|f| f.reveal(p.first, p.sel));
        if let Some((p, first)) = self.palette.as_mut().zip(first) {
            p.first = first;
        }
    }

    /// Back to the menu under this one. False when there is none.
    fn close_submenu(&mut self) -> bool {
        let Some(under) = self.palette.as_mut().and_then(|p| p.under.take()) else {
            return false;
        };
        self.palette = Some(*under);
        self.request_redraw();
        true
    }

    /// A theme row that is selected shows on the window at once; leaving it
    /// brings the user's own colours back. Nothing is saved until it is run.
    fn sync_theme_preview(&mut self) {
        let row = self.palette.as_ref().and_then(|p| {
            let on = p.sel != MENU_NO_SEL;
            on.then(|| self.palette_rows(&p.query).into_iter().nth(p.sel))?
        });
        let want = match row {
            Some((PaletteRow::Theme(pick), _)) => Some(pick),
            _ => None,
        };
        if want == self.theme_preview {
            return;
        }
        self.theme_preview = want;
        let colors = match want {
            Some(ThemePick::Mode(choice)) => theme::pair(choice, self.config.system_apps_light),
            Some(ThemePick::Named(i)) => match render::gallery().get(i) {
                Some(t) => theme::Colors::from_parts(t.bg, t.fg, t.palette),
                None => return,
            },
            None => render::resolved_colors(&self.config),
        };
        if let Some(r) = self.renderer.as_mut() {
            r.set_colors(colors.bg, colors.fg, colors.palette);
        }
    }

    /// Show another of the palette's tabs, with what was typed kept.
    fn show_palette_tab(&mut self, tab: usize) {
        let mode = PALETTE_TABS[tab];
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        if p.mode == mode {
            return;
        }
        let query = p.query.clone();
        match mode {
            PaletteMode::QuickOpen => self.open_quick_open(),
            PaletteMode::ProjectSearch => self.open_project_search(),
            PaletteMode::GlobalSearch => self.open_global_search(),
            PaletteMode::History => {
                let rows = self.history_rows(200);
                self.open_palette_rows(mode, String::new(), rows);
            }
            _ => self.open_palette(String::new()),
        }
        // a pane with no local folder has no files to search: the list stays
        if let Some(p) = self.palette.as_mut() {
            p.query = query;
        }
        self.sync_project_search();
        self.request_redraw();
    }

    /// The palette owns the keyboard while open: type to filter, arrows to
    /// move, Enter to run, Esc to dismiss.
    fn palette_input(&mut self, event: &KeyEvent, el: &ActiveEventLoop) {
        use winit::keyboard::{Key, NamedKey};
        if let Some(p) = self.palette.as_mut() {
            p.pressed = None;
            p.wheel = 0.0;
        }
        if self.modifiers.control_key()
            && !self.modifiers.alt_key()
            && event.physical_key
                == winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyV)
        {
            if let Some(text) = self.clipboard().and_then(|c| c.get_text().ok()) {
                if let Some(p) = self.palette.as_mut() {
                    p.query
                        .extend(text.chars().filter(|c| !c.is_control()).take(256));
                    p.rewind();
                }
            }
            self.sync_project_search();
            self.request_redraw();
            return;
        }
        let Some(p) = self.palette.as_mut() else {
            return;
        };
        match &event.logical_key {
            Key::Named(k @ (NamedKey::ArrowLeft | NamedKey::ArrowRight))
                if p.mode.menu_anchor().is_some() =>
            {
                // toward the reading end goes in, the other way comes back
                let inward = (*k == NamedKey::ArrowLeft) == lang::rtl();
                let (q, sel, quick) = (p.query.clone(), p.sel, p.quick());
                let shapes = menu::shapes(&self.palette_rows(&q), quick);
                if let Some(next) = menu::along_quick(&shapes, sel, inward) {
                    if let Some(p) = self.palette.as_mut() {
                        p.sel = next;
                    }
                    self.request_redraw();
                } else if !inward {
                    self.close_submenu();
                } else if let Some((PaletteRow::Sub(kind), _)) =
                    self.palette_rows(&q).into_iter().nth(sel)
                {
                    self.open_submenu(kind, true);
                }
                return;
            }
            Key::Named(NamedKey::Escape) => {
                let mode = p.mode;
                if self.close_submenu() {
                    return;
                }
                self.palette = None;
                match mode {
                    // the upload input backs out to the listing, not out
                    // of the browser
                    PaletteMode::SftpUpload => self.reopen_sftp_palette(),
                    PaletteMode::Sftp | PaletteMode::SftpHosts => {
                        self.close_sftp();
                    }
                    PaletteMode::ProjectSearch => self.cancel_project_search(),
                    _ => {}
                }
            }
            Key::Named(NamedKey::Tab) => {
                if let Some(tab) = palette_tab(p.mode) {
                    let step = if self.modifiers.shift_key() { -1 } else { 1 };
                    self.show_palette_tab(keyroute::cycle(tab, step, PALETTE_TABS.len()));
                }
                return;
            }
            Key::Named(NamedKey::Backspace) => {
                p.query.pop();
                p.rewind();
            }
            Key::Named(k @ (NamedKey::ArrowDown | NamedKey::ArrowUp)) => {
                let step = if *k == NamedKey::ArrowUp { -1 } else { 1 };
                let rows = self.palette_rows(&self.palette.as_ref().unwrap().query.clone());
                let selectable: Vec<bool> = rows
                    .iter()
                    .map(|(r, _)| !matches!(r, PaletteRow::Separator))
                    .collect();
                if !selectable.is_empty() {
                    let p = self.palette.as_mut().unwrap();
                    let shapes = menu::shapes(&rows, p.quick());
                    let (quick, from) = menu::quick_line(&shapes, chosen_row(&rows, p.sel), step);
                    p.sel = menu_arrow_sel(from, step, &selectable);
                    if p.sel < quick {
                        p.sel = 0;
                    }
                    self.keep_menu_row_in_view();
                }
            }
            Key::Named(NamedKey::Enter) => {
                let q = p.query.clone();
                let sel = p.sel;
                let mode = p.mode;
                if sel == MENU_NO_SEL {
                    // nothing chosen yet: Enter must not run a row
                    self.request_redraw();
                    return;
                }
                let rows = self.palette_rows(&q);
                let sel = chosen_row(&rows, sel);
                if let Some((row, _)) = rows.into_iter().nth(sel) {
                    match row {
                        PaletteRow::Sub(kind) => self.open_submenu(kind, true),
                        row => self.palette_run(row, el),
                    }
                    return;
                }
                self.palette = None;
                if mode == PaletteMode::SftpUpload {
                    self.reopen_sftp_palette();
                }
            }
            Key::Character(c) => {
                let c = c.clone();
                self.palette_type(&c);
                return;
            }
            // winit names the space bar; without this a label with a space
            // in it (most Arabic labels, every tab name of two words) could
            // not be typed
            Key::Named(NamedKey::Space) => {
                p.query.push(' ');
                p.rewind();
            }
            _ => {}
        }
        self.sync_project_search();
        self.request_redraw();
    }

    /// Palette rows matching the query. The mode picks the source once: rename
    /// rows, a menu, a child list, or the built-ins plus search extras. Matching
    /// is case-insensitive and substring, on the label the user actually sees —
    /// searching a hidden id would be a guessing game.
    fn palette_rows(&self, query: &str) -> Vec<(PaletteRow, String)> {
        match self.palette.as_ref() {
            Some(p) => self.rows_of(p, query),
            None => self.search_palette_rows(query, &[]),
        }
    }

    fn rows_of(&self, p: &Palette, query: &str) -> Vec<(PaletteRow, String)> {
        match p.mode {
            PaletteMode::Rename(target) => rename_rows(target, query),
            PaletteMode::ContextMenu { .. } => filter_palette_rows(self.context_rows(), query),
            PaletteMode::ShellMenu { .. } => filter_palette_rows(
                shell_menu_rows(&self.shell_profiles, &self.config.shell_program()),
                query,
            ),
            PaletteMode::AddSshHost => add_ssh_host_rows(query),
            PaletteMode::SftpUpload => sftp_upload_rows(query),
            PaletteMode::Telnet => telnet_rows(query),
            PaletteMode::GlobalSearch => self.global_search_rows(query),
            PaletteMode::OutputLines => output_list::rows(&p.extras, query),
            PaletteMode::ProjectSearch => self.project_search_rows(),
            PaletteMode::Layouts => filter_palette_rows(self.layout_rows(), query),
            PaletteMode::SaveLayout => {
                let q = query.trim();
                if q.is_empty() {
                    Vec::new()
                } else {
                    vec![(
                        PaletteRow::LayoutSaveAs(q.to_string()),
                        format!("{}: {}", tr("حفظ باسم", "Save as"), chrome_text(q)),
                    )]
                }
            }
            PaletteMode::SubMenu { .. }
            | PaletteMode::TabMenu { .. }
            | PaletteMode::SshHosts
            | PaletteMode::SshIdentity
            | PaletteMode::Detached
            | PaletteMode::QuickOpen
            | PaletteMode::History
            | PaletteMode::Snippets
            | PaletteMode::PasteHistory
            | PaletteMode::CommandHistory
            | PaletteMode::PasteTransform
            | PaletteMode::SftpHosts
            | PaletteMode::Sftp
            | PaletteMode::Forwards => filter_palette_rows(p.extras.clone(), query),
            PaletteMode::Search => self.search_palette_rows(query, &p.extras),
        }
    }

    /// The Ctrl+Shift+P row set: built-ins, groups, plugin actions, then the
    /// search extras. The live BiDi row names the current mode; the static
    /// label still matches, so a search for the shortcut's name finds it.
    fn search_palette_rows(
        &self,
        query: &str,
        extras: &[(PaletteRow, String)],
    ) -> Vec<(PaletteRow, String)> {
        let q = query.trim().to_lowercase();
        let hit = |label: &str| q.is_empty() || label.to_lowercase().contains(&q);
        let mut rows: Vec<(PaletteRow, String)> = Vec::new();
        if !self.elevated {
            rows.extend(alias_rows(&self.config.aliases, query));
        }
        let bidi_now = self.focused_bidi_mode();
        for a in keybinds::Action::ALL {
            let label = if a == keybinds::Action::BidiToggle {
                bidi_now.palette_label()
            } else {
                a.label().to_string()
            };
            let row = PaletteRow::Builtin(a);
            if palette_row_matches(&row, &label, &q) {
                rows.push((row, label));
            }
        }
        let group_labels: Vec<(u32, String)> = self
            .groups
            .iter()
            .map(|g| (g.id, self.groups.label(g.id)))
            .collect();
        rows.extend(
            group_rows(&group_labels, self.active_group())
                .into_iter()
                .filter(|(_, label)| hit(label)),
        );
        for (i, act) in plugins::registry().actions.iter().enumerate() {
            if hit(&plugin_row_label(&act.label)) {
                // BAYAN-007: badged, so a plugin row never reads as built-in
                rows.push((PaletteRow::Plugin(i), plugin_row_label(&act.label)));
            }
        }
        rows.extend(
            extras
                .iter()
                .filter(|(row, label)| palette_row_matches(row, label, &q))
                .cloned(),
        );
        if q.is_empty() {
            return with_sections(rows);
        }
        rows
    }

    fn palette_run(&mut self, row: PaletteRow, el: &ActiveEventLoop) {
        if let PaletteRow::Sub(kind) = row {
            return self.open_submenu(kind, false);
        }
        let list = self.palette.take();
        // Leaving the project-search mode (any row but a hit, which cancels
        // itself) stops the background walk.
        if self.project.is_some() && !matches!(row, PaletteRow::ProjectHit { .. }) {
            self.cancel_project_search();
        }
        match row {
            // Phase 4a: a divider does nothing, ever.
            PaletteRow::Separator | PaletteRow::Sub(_) => {}
            PaletteRow::Theme(ThemePick::Named(i)) => {
                self.apply_theme(i);
                self.save_config();
            }
            PaletteRow::Theme(ThemePick::Mode(choice)) => {
                self.set_appearance(choice);
                self.save_config();
            }
            PaletteRow::OpenSessionFile => self.open_session_file(),
            PaletteRow::SpellFix(with) => {
                if let Some((pane, word)) = self.menu_word.take() {
                    self.spell_fix = Some(spell::Fix::new(pane, word, with, Instant::now()));
                }
            }
            PaletteRow::SpellLearn(word) => self.speller.learn(word),
            PaletteRow::SpellToggle => {
                let on = !self.config.spell_check_on();
                self.remember(on, |c, v| c.spell_check = Some(v));
                self.save_config();
            }
            PaletteRow::SuggestToggle => {
                let on = !self.config.command_suggestions_on();
                self.remember(on, |c, v| c.command_suggestions = Some(v));
                self.save_config();
            }
            PaletteRow::CompleteToggle => self.toggle_tab_completion(),
            PaletteRow::BranchToggle => self.toggle_git_branch(),
            PaletteRow::Recall(command) => self.recall_command(&command),
            PaletteRow::SetAlias(name, value) => {
                self.remember((name, value), |c, (name, value)| {
                    if value.is_empty() {
                        c.aliases.remove(&name);
                    } else {
                        c.aliases.insert(name, value);
                    }
                });
                self.save_config();
            }
            PaletteRow::MoreCommands => self.open_palette(String::new()),
            // the SAME dispatch a keybinding uses, not a parallel copy
            PaletteRow::Builtin(a) => self.perform_action(a, el),
            PaletteRow::Shell(command) => {
                let cwd = self.session().and_then(|s| s.spawn_cwd());
                // A custom row's token is its name; a detected row's is its
                // command. Both resolve through the same `find_profile`, so
                // the profile's cwd/env travel with the spawn.
                let profile = shells::find_profile(&self.shell_profiles, &command).cloned();
                let before = self.tabs.len();
                match profile {
                    Some(profile) => {
                        let cwd = profile.cwd.clone().or(cwd);
                        let spawn = profile.command.clone();
                        self.spawn_tab_profile(cwd, &spawn, None, None, Some(profile));
                    }
                    None => self.spawn_tab_command(cwd, &command, None),
                }
                if self.tabs.len() == before && self.blocked_link.is_none() {
                    let title = tr("تعذر تشغيل الطرفية", "Could not start the shell");
                    self.report_error(title, &command);
                }
            }
            PaletteRow::CopyText(text) => self.set_clipboard(text),
            PaletteRow::QuickTab(tab, pane) => {
                self.switch_tab(tab);
                self.focus_pane_at(pane);
                self.sync_focus(None);
            }
            PaletteRow::GlobalHit(tab, pane, query, regex) => {
                self.switch_tab(tab);
                self.focus_pane_at(pane);
                if let Some(session) = self.session() {
                    let (hl, status) = session.search_step(
                        &query,
                        &None,
                        alacritty_terminal::index::Direction::Left,
                        regex,
                    );
                    self.search = Some(SearchState {
                        query,
                        regex,
                        hl,
                        selected_needle: None,
                        status: status.map_or(SearchStatus::Idle, SearchStatus::Counted),
                    });
                }
                self.sync_focus(None);
            }
            PaletteRow::RenameTab(name) => self.rename_tab(name),
            PaletteRow::ShowGroup(g) => self.show_group(g),
            PaletteRow::MoveToGroup(g) => self.move_tab_to_group(g),
            PaletteRow::TabColor(color) => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.color = color;
                }
                self.save_state();
            }
            PaletteRow::CopyFolder => {
                if let Some(cwd) = self.session().and_then(|s| s.spawn_cwd()) {
                    self.set_clipboard(cwd);
                }
            }
            PaletteRow::CloseTabs(menu::Closing::This) => self.request_close_tab(self.active, el),
            PaletteRow::CloseTabs(which) => {
                self.request_close_beside(which == menu::Closing::After, el);
            }
            PaletteRow::OpenRenameGroup => self.open_rename_group(),
            PaletteRow::RenameGroup(name) => self.rename_group(name),
            PaletteRow::OpenSsh => self.open_ssh_menu(),
            PaletteRow::SshHost(token) => self.open_ssh_host(&token),
            PaletteRow::OpenSshIdentity => self.open_ssh_identity_menu(),
            PaletteRow::SshIdentity(identity) => self.ssh_identity = identity,
            PaletteRow::SshNewHost(None) => self.open_add_ssh_host(),
            PaletteRow::SshNewHost(Some(token)) => self.add_ssh_host(&token),
            PaletteRow::OpenSshConfig => self.open_ssh_config_file(),
            PaletteRow::OpenSshHostsConfig => self.open_bayan_config_file(),
            PaletteRow::DetachSession => self.detach_focused(el),
            PaletteRow::OpenDetached => self.open_detached_menu(),
            PaletteRow::Reattach(id) => self.reattach_session(id),
            PaletteRow::KillSession(id) => self.kill_detached(id),
            PaletteRow::OpenSnippets => self.open_snippets_menu(),
            PaletteRow::Snippet(text) => {
                // User-authored text, but it still waits on the paste-guard
                // card like a palette command (Enter sends, Esc drops).
                self.insert_pending(
                    text,
                    tr("إدراج قصاصة من اللوحة", "Insert a snippet from the palette").into(),
                );
            }
            PaletteRow::OpenTelnet => {
                self.open_palette_rows(PaletteMode::Telnet, String::new(), Vec::new());
            }
            PaletteRow::TelnetConnect(token) => {
                if let Some((host, port)) = telnet::target(&token) {
                    self.spawn_telnet(&host, port);
                }
            }
            PaletteRow::OpenForwards => self.open_forwards_menu(),
            PaletteRow::ForwardToggle(i) => {
                if let Some(spec) = self.config.ssh_forwards.get(i).cloned() {
                    if self.forward_running(&spec) {
                        self.stop_forward(&spec);
                    } else {
                        self.start_forward(&spec);
                    }
                }
            }
            PaletteRow::OpenSftp => self.open_sftp_hosts(),
            PaletteRow::SftpHost(token) => self.start_sftp_browser(&token),
            PaletteRow::SftpDir(name) => self.sftp_list(Some(&name)),
            PaletteRow::SftpUp => self.sftp_list(Some("..")),
            PaletteRow::SftpRefresh => self.sftp_list(None),
            PaletteRow::SftpFile(name) => self.sftp_download(&name),
            PaletteRow::SftpUpload => {
                self.open_palette_rows(PaletteMode::SftpUpload, String::new(), Vec::new());
            }
            PaletteRow::SftpUploadPath(path) => self.sftp_upload(&path),
            PaletteRow::SftpStatus(_) => {}
            PaletteRow::OpenPasteHistory => self.open_paste_history_menu(),
            PaletteRow::OpenOutputLines => self.open_output_lines(),
            PaletteRow::KeepAwake => self.toggle_awake(),
            PaletteRow::OutputLine(abs) => {
                if let Some(pane) = self.tabs.get(self.active).map(|t| t.focused) {
                    self.back_to_command(pane, abs);
                }
            }
            PaletteRow::CopyOutputLines(query) => {
                let lines = list.map(|p| p.extras).unwrap_or_default();
                self.set_clipboard(output_list::text(&lines, &query));
            }
            PaletteRow::PasteHistoryEntry(text) => {
                self.insert_pending(
                    text,
                    tr("إدراج من سجل اللصق", "Insert from paste history").into(),
                );
            }
            PaletteRow::OpenPasteTransform => self.open_paste_transform_menu(),
            PaletteRow::PasteTransform(transform) => self.apply_paste_transform(transform),
            PaletteRow::OpenProjectSearch => self.open_project_search(),
            PaletteRow::OpenLayouts => {
                let rows = self.layout_rows();
                self.open_palette_rows(PaletteMode::Layouts, String::new(), rows);
            }
            PaletteRow::LayoutApply(name) => self.apply_layout(&name),
            PaletteRow::LayoutDelete(name) => {
                self.reread_layouts();
                layouts::remove(&mut self.layouts, &name);
                self.persist_layouts();
                let rows = self.layout_rows();
                self.open_palette_rows(PaletteMode::Layouts, String::new(), rows);
            }
            PaletteRow::LayoutSaveAs(name) => {
                if let Some(layout) = self.capture_layout(&name) {
                    self.reread_layouts();
                    layouts::upsert(&mut self.layouts, layout);
                    self.persist_layouts();
                }
                self.palette = None;
            }
            PaletteRow::OpenSaveLayout => {
                self.open_palette_rows(PaletteMode::SaveLayout, String::new(), Vec::new());
            }
            PaletteRow::ProjectHit { path, line, col } => {
                // The SAME route a Ctrl+click on a path:line:col link uses:
                // plan_file gates the path, settle re-checks it off the UI
                // thread (walk_live), and the editor template opens it. No
                // second opener, and the search state is cancelled on close.
                self.cancel_project_search();
                let span = link::LinkSpan {
                    start_col: 0,
                    end_col: 0,
                    kind: link::LinkKind::File {
                        path,
                        line,
                        col: Some(col),
                    },
                };
                let action = span.activate(
                    None,
                    elevate::configured_editor(self.elevated, self.config.editor.as_deref()),
                );
                match action {
                    link::Action::Refuse { reason, shown } => self.refuse_link(reason, &shown),
                    other => self.spawn_link_open(other),
                }
            }
            PaletteRow::IssueJump(location) => {
                // Same link route as a project hit: the scanner's own
                // path:line:col rules, plan_file's gate, walk_live off the UI
                // thread. A relative location joins the pane's folder first.
                let cwd = self.session().and_then(|s| s.spawn_cwd());
                if let Some(span) = issue_jump_span(cwd.as_deref(), &location) {
                    let action = span.activate(
                        None,
                        elevate::configured_editor(self.elevated, self.config.editor.as_deref()),
                    );
                    match action {
                        link::Action::Refuse { reason, shown } => self.refuse_link(reason, &shown),
                        other => self.spawn_link_open(other),
                    }
                }
            }
            PaletteRow::InsertCommand(text) => {
                self.paste_palette_command(text.to_string());
            }
            PaletteRow::FavoriteCommand(text) | PaletteRow::HistoryCommand(text) => {
                self.paste_palette_command(text);
            }
            PaletteRow::OpenPath(path) => {
                self.spawn_tab(Some(path));
            }
            PaletteRow::PinnedTab(token) => {
                let profile = shells::find_profile(&self.shell_profiles, &token).cloned();
                if let Some(profile) = profile {
                    let cwd = profile
                        .cwd
                        .clone()
                        .or_else(|| self.session().and_then(|s| s.spawn_cwd()));
                    let name = Some(profile.name.clone());
                    let command = profile.command.clone();
                    self.spawn_tab_profile(cwd, &command, None, name, Some(profile));
                }
            }
            PaletteRow::Plugin(i) => {
                // BAYAN-007: never a raw PTY write. Like InsertCommand, the
                // text waits on the paste-guard card (Enter sends it through
                // send_paste → normalize_paste, Esc drops it), and the card
                // names the plugin action that asked.
                if let Some(act) = plugins::registry().actions.get(i) {
                    let pane = self.focused_pane_id();
                    self.pending_paste = Some(plugin_pending(&act.label, &act.send, pane));
                }
            }
        }
        self.request_redraw();
    }

    /// Insert a palette command at the focused prompt through the paste guard.
    fn paste_palette_command(&mut self, text: String) {
        self.insert_pending(
            text,
            tr(
                "إدراج أمر من لوحة الأوامر",
                "Insert a command from the palette",
            )
            .into(),
        );
    }

    /// Hold user-chosen text (a snippet, a history entry, a transform
    /// result) on the confirm card. It is never typed without Enter.
    fn insert_pending(&mut self, text: String, reason: String) {
        self.pending_paste = Some(PendingPaste {
            kind: PendingKind::Paste,
            pane: self.focused_pane_id(),
            lines: text.lines().count().max(1),
            chars: text.chars().count(),
            text,
            reason,
            lua: None,
            scroll: 0,
            saw_end: true,
            editing: false,
        });
    }

    /// Run one rebindable action (the keymap's dispatch target).
    fn perform_action(&mut self, action: keybinds::Action, el: &ActiveEventLoop) {
        use keybinds::Action::*;
        match action {
            NewTab => {
                // new tab inherits the active pane's directory, and only if
                // that directory exists — a stale OSC 7 must not become the cwd
                let cwd = self.session().and_then(|s| s.spawn_cwd());
                self.spawn_tab(cwd);
                self.request_redraw();
            }
            ClosePane => {
                let (ti, pi) = (
                    self.active,
                    self.tabs.get(self.active).map_or(0, |t| t.focused),
                );
                if self.config.confirm_close_on() && self.running_command(ti, pi).is_some() {
                    self.pending_close = Some(CloseTarget::Pane(ti, pi));
                    self.request_redraw();
                    return;
                }
                self.remove_pane(ti, pi, el);
            }
            HintJump => self.arm_hints(),
            SidePanel => self.toggle_side(),
            FocusSidePanel => self.focus_side(),
            PromptStyle => self.open_posh(),
            Search | SearchRegex => {
                let (selected, restore) = self.focused_pane().map_or((None, false), |pane| {
                    pane.session.selection_seed(pane.visual_selection.as_ref())
                });
                self.search = Some(SearchState::from_selection(
                    selected.as_deref(),
                    restore && self.claude_active(),
                ));
                if action == SearchRegex {
                    if let Some(st) = self.search.as_mut() {
                        st.regex = true;
                        st.selected_needle = None;
                    }
                }
                self.search_refresh();
                self.request_redraw();
            }
            Settings => {
                self.settings = Some(0);
                self.settings_query = String::new();
                self.settings_focus = None;
                self.request_redraw();
            }
            ExportHistory => self.export_scrollback(false),
            ExportHistoryTimed => self.export_scrollback(true),
            LogOutput => self.toggle_log(),
            Copy => {
                self.copy_selection(false);
            }
            SelectAll => {
                // The cached drag snapshot belongs to the old range; drop it
                // so copy and highlight read the native select-all.
                if let Some(pane) = self.focused_pane_mut() {
                    pane.visual_selection = None;
                    pane.session.select_all();
                }
                self.request_redraw();
            }
            Paste => self.paste(),
            SplitH => self.split(Orientation::Row),
            SplitV => self.split(Orientation::Column),
            Cockpit => {
                self.cockpit = true;
                self.cockpit_sel = self.active;
                self.request_redraw();
            }
            PromptPrev => self.jump_command(-1),
            PromptNext => self.jump_command(1),
            ClaudeToggle => {
                // auto -> manual flip -> auto (EasyTer's toggle semantics)
                if self.auto_follow {
                    self.claude_manual = !self.claude_active();
                    self.auto_follow = false;
                } else {
                    self.auto_follow = true;
                }
                self.request_redraw();
            }
            BidiToggle => self.toggle_bidi_reorder(),
            ResetKeyboard => {
                if let Some(s) = self.session_mut() {
                    s.reset_keyboard();
                }
            }
            RenameTab => self.open_rename_tab(),
            Broadcast => self.toggle_broadcast(),
            ZoomPane => self.toggle_zoom(),
            ArrangePanes => self.equalize_panes(),
            CopyLastOutput => self.copy_last_output(),
            PauseOutput => {
                if let Some(session) = self.session_mut() {
                    session.toggle_output_paused();
                }
                self.request_redraw();
            }
            QuickOpen => self.open_quick_open(),
            GlobalSearch => self.open_global_search(),
            NewGroup => self.new_group(),
            NextGroup => self.step_group(false),
            // the bar is mirrored, and the names say left and right
            MoveTabBack => self.move_active_tab(!lang::rtl()),
            MoveTabForward => self.move_active_tab(lang::rtl()),
            PrevGroup => self.step_group(true),
            CopyMode => self.toggle_copy_mode(),
            CopyClean => {
                self.copy_selection_clean();
            }
            Fullscreen => self.toggle_fullscreen(),
            ClearScrollback => self.clear_scrollback(),
            ResetTerminal => {
                if let Some(s) = self.session_mut() {
                    s.reset_modes();
                }
                // a drag the program was tracking has no program side now
                self.abandon_mouse();
                self.request_redraw();
            }
            NewWindow => self.open_new_window(),
            ReopenTab => self.reopen_tab(),
            DuplicateTab => {
                let Some((cwd, command)) = self.tabs.get(self.active).and_then(|tab| {
                    let pane = tab.panes.get(tab.focused)?;
                    let cwd = pane.session.spawn_cwd();
                    Some((cwd, duplicate_command(&pane.command, pane.mux.is_some())))
                }) else {
                    return;
                };
                // the pane's own command line, the one a restored session
                // starts it with; a mux pane lives in the server, so its
                // copy is an ordinary new tab
                let command = command.unwrap_or_else(|| self.spawn_shell());
                self.spawn_tab_command(cwd, &command, None);
                self.request_redraw();
            }
        }
    }

    /// F11. Borderless on the monitor the window is on; the same key
    /// returns to the rectangle it had.
    fn toggle_fullscreen(&mut self) {
        if let Some(w) = &self.window {
            let on = w.fullscreen().is_some();
            w.set_fullscreen((!on).then_some(winit::window::Fullscreen::Borderless(None)));
        }
        // a divider or selection drag was measured against the old size
        self.abandon_mouse();
        self.drag_divider = None;
        self.request_redraw();
    }

    fn clear_scrollback(&mut self) {
        if let Some(id) = self.focused_pane_id() {
            self.drop_smooth(id);
        }
        if let Some(s) = self.session_mut() {
            s.clear_scrollback();
        }
        // a hit in the cleared lines is gone, and so is its count
        if let Some(st) = self.search.as_mut() {
            st.hl = None;
            st.status = SearchStatus::Idle;
        }
        self.invalidate_focused_links();
        self.request_redraw();
    }

    /// Ctrl+Shift+N: a second Bayan process. It is the jump list's
    /// "New window" launch; an elevated window opens an elevated one.
    fn open_new_window(&mut self) {
        let started = std::env::current_exe().and_then(|exe| {
            std::process::Command::new(exe)
                .args(new_window_args(self.elevated))
                .spawn()
        });
        if let Err(error) = started {
            self.report_error(
                tr("تعذر فتح نافذة جديدة", "Could not open a new window"),
                &error.to_string(),
            );
        }
    }

    /// Keyboard while the shortcuts editor is open: arrows select, Enter
    /// captures, Delete restores a default, Esc closes (or cancels a
    /// capture). A capture takes the next bindable chord.
    fn shortcuts_input(&mut self, event: &KeyEvent, el: &ActiveEventLoop) {
        let _ = el;
        let Some(st) = self.shortcuts.as_mut() else {
            return;
        };
        let n = keybinds::Action::ALL.len();
        if st.capturing {
            if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                st.capturing = false;
                self.request_redraw();
                return;
            }
            let (ctrl, shift, alt) = (
                self.modifiers.control_key(),
                self.modifiers.shift_key(),
                self.modifiers.alt_key(),
            );
            let Some(chord) = keybinds::chord_from(event.physical_key, ctrl, shift, alt) else {
                return; // a bare modifier — keep waiting for the real key
            };
            if !chord.is_bindable() {
                st.flash = Some(
                    tr(
                        "الاختصار يحتاج Ctrl أو Alt أو مفتاح F",
                        "A shortcut needs Ctrl, Alt or an F key",
                    )
                    .to_string(),
                );
                st.capturing = false;
                self.request_redraw();
                return;
            }
            let action = keybinds::Action::ALL[st.sel];
            if let Some(owner) = keybinds::lookup(&self.keymap, chord) {
                if owner != action {
                    st.flash = Some(lang::trf(
                        "«{name}» يستخدم هذا الاختصار",
                        "“{name}” already uses this shortcut",
                        &[("name", owner.label())],
                    ));
                    st.capturing = false;
                    self.request_redraw();
                    return;
                }
            }
            st.capturing = false;
            st.flash = None;
            self.set_binding(action, chord);
            return;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.shortcuts = None;
                self.save_config();
                self.request_redraw();
            }
            Key::Named(
                key @ (NamedKey::ArrowUp
                | NamedKey::ArrowDown
                | NamedKey::PageUp
                | NamedKey::PageDown
                | NamedKey::Home
                | NamedKey::End),
            ) => {
                let to = match key {
                    NamedKey::ArrowUp => keyroute::cycle(st.sel, -1, n),
                    NamedKey::ArrowDown => keyroute::cycle(st.sel, 1, n),
                    NamedKey::PageUp => st.sel.saturating_sub(8),
                    NamedKey::PageDown => (st.sel + 8).min(n - 1),
                    NamedKey::Home => 0,
                    _ => n - 1,
                };
                self.select_shortcut(to);
            }
            Key::Named(NamedKey::Enter) => {
                st.capturing = true;
                let at = st.sel;
                self.select_shortcut(at);
            }
            Key::Named(NamedKey::Delete) | Key::Named(NamedKey::Backspace) => {
                let action = keybinds::Action::ALL[st.sel];
                st.flash = None;
                self.clear_binding(action);
            }
            _ => {}
        }
    }

    /// Put the shortcuts editor on row `i`, in sight.
    fn select_shortcut(&mut self, i: usize) {
        if let Some(st) = self.shortcuts.as_mut() {
            st.sel = i;
            st.flash = None;
        }
        if let Some((r, w)) = self.renderer.as_mut().zip(self.window.as_ref()) {
            let s = w.inner_size();
            let n = keybinds::Action::ALL.len();
            r.reveal_shortcut((s.width as usize, s.height as usize), n, i);
        }
        self.request_redraw();
    }

    /// Turn the wheel `rows` rows down over the shortcuts editor.
    pub(crate) fn scroll_shortcuts(&mut self, rows: i32) {
        if let Some((r, w)) = self.renderer.as_mut().zip(self.window.as_ref()) {
            let s = w.inner_size();
            let n = keybinds::Action::ALL.len();
            r.scroll_shortcuts((s.width as usize, s.height as usize), n, rows);
        }
        self.request_redraw();
    }

    fn open_shortcuts(&mut self) {
        self.shortcuts = Some(ShortcutsState::default());
        if let Some(r) = self.renderer.as_mut() {
            r.shortcuts_scroll = 0;
        }
        self.request_redraw();
    }

    /// Store a binding (pruned back out if it IS the default) and rebuild
    /// the live keymap.
    fn set_binding(&mut self, action: keybinds::Action, chord: keybinds::Chord) {
        let stored = if chord == action.default_chord() {
            None
        } else {
            Some(chord.to_config())
        };
        apply_shortcut(
            &mut self.json_config.keybinds,
            &mut self.config.keybinds,
            action.id(),
            stored,
        );
        self.keymap = keybinds::effective_map(&self.config);
        self.request_redraw();
    }

    fn clear_binding(&mut self, action: keybinds::Action) {
        apply_shortcut(
            &mut self.json_config.keybinds,
            &mut self.config.keybinds,
            action.id(),
            None,
        );
        self.keymap = keybinds::effective_map(&self.config);
        self.request_redraw();
    }

    /// A click while the shortcuts editor is open: a row selects and starts
    /// a capture; anywhere else closes (saving).
    fn shortcuts_click(&mut self, px: f64, py: f64) {
        let Some((fw, fh)) = self.window.as_ref().map(|w| {
            let s = w.inner_size();
            (s.width as usize, s.height as usize)
        }) else {
            return;
        };
        let n = keybinds::Action::ALL.len();
        let Some(lay) = self
            .renderer
            .as_ref()
            .map(|r| r.shortcuts_layout(fw, fh, n))
        else {
            return;
        };
        if !render::rect_hit(lay.card, px, py) {
            self.shortcuts = None;
            self.save_config();
            self.request_redraw();
            return;
        }
        if let Some(i) = lay.row_at(px, py) {
            if let Some(st) = self.shortcuts.as_mut() {
                st.sel = i;
                st.capturing = true;
                st.flash = None;
                self.request_redraw();
            }
        }
    }

    /// Start the blink over from its "on" half. The clock used to run from
    /// `App::new`, so the first cursor a new window could draw landed in the
    /// "off" half and stayed hidden for half a second more.
    fn restart_blink(&mut self) {
        self.last_input = Instant::now();
    }

    /// Blink phase now + when it next flips. (true, None) = solid cursor,
    /// nothing to schedule: blink off, window unfocused, or 15s idle.
    fn cursor_blink_state(&self) -> (bool, Option<Instant>) {
        if !self.config.cursor_blink_on() || !self.focused {
            return (true, None);
        }
        let elapsed = self.last_input.elapsed();
        if elapsed >= BLINK_STOP {
            return (true, None);
        }
        let k = elapsed.as_millis() / BLINK_MS;
        let on = k.is_multiple_of(2);
        let next_flip =
            self.last_input + std::time::Duration::from_millis(((k + 1) * BLINK_MS) as u64);
        // the wake at the 15s mark restores the solid cursor
        let deadline = self.last_input + BLINK_STOP;
        (on, Some(next_flip.min(deadline)))
    }

    /// The focused pane's running command, if any (drives the close guard).
    fn running_command(&self, ti: usize, pi: usize) -> Option<String> {
        self.tabs.get(ti)?.panes.get(pi)?.running()
    }

    /// How many panes across all tabs are mid-command right now.
    fn running_count(&self) -> usize {
        self.running_names().len()
    }

    /// The commands closing the window would end, as they may be shown.
    fn running_names(&self) -> Vec<String> {
        self.tabs
            .iter()
            .flat_map(|t| &t.panes)
            .filter_map(|p| p.running())
            .map(|command| chrome_text(&command))
            .collect()
    }

    /// The language list's choice: the first entry follows Windows, the rest
    /// are saved by id. Every label is read from `lang` each frame, so the
    /// next frame is wholly in the new language; the settings panel stays
    /// open, mirrored when the direction changes.
    fn set_language(&mut self, choice: Option<lang::Lang>) {
        self.remember(choice.map(|l| l.id().to_string()), |c, v| c.language = v);
        lang::set(self.config.lang());
        self.apply_icon();
        if let Some(r) = self.renderer.as_mut() {
            r.language_changed();
        }
        self.save_config();
        self.request_redraw();
    }

    fn report_error(&mut self, reason: &str, detail: &str) {
        eprintln!("bayan: {reason}: {detail}");
        self.blocked_link = Some(BlockedLink {
            reason: reason.to_string(),
            shown: link::preview_with(detail, 240, |c| c != '\n' && link::is_forbidden(c)),
            confirm: None,
            is_app_error: true,
        });
        self.request_redraw();
    }

    /// A panel edit lands in the runtime config and in the JSON document.
    /// Lua-only values stay on `config` and are not copied here.
    fn remember<T: Clone>(&mut self, value: T, write: impl Fn(&mut config::UserConfig, T)) {
        write(&mut self.config, value.clone());
        write(&mut self.json_config, value);
    }

    /// The Arabic admin card. A config-load error already on the card stays;
    /// the notice is appended instead of replacing it.
    fn apply_admin_notice(&mut self) {
        if !self.elevated {
            return;
        }
        let (title, body) = elevate::admin_notice();
        if let Some(block) = self.blocked_link.as_mut() {
            block.shown = elevate::with_admin_notice(Some(&block.shown), title, body);
        } else {
            self.blocked_link = Some(BlockedLink {
                reason: title.to_string(),
                shown: body.to_string(),
                confirm: None,
                is_app_error: true,
            });
        }
    }

    fn save_config(&mut self) {
        if !elevate::may_write_bayan(self.elevated) {
            self.report_error(
                tr("نافذة مسؤول", "Administrator window"),
                tr(
                    "لا يُحفظ الإعداد من نافذة المسؤول.",
                    "Settings are not saved from an administrator window.",
                ),
            );
            return;
        }
        let bytes = match save_bytes(&self.config_load_error, &self.json_config) {
            Ok(bytes) => bytes,
            Err(error) => {
                if self.config_load_error.is_some() {
                    self.report_config_load_error();
                } else {
                    self.report_error(tr("تعذر حفظ الإعدادات", "Could not save settings"), &error);
                }
                return;
            }
        };
        // Arm the watcher before the rename, so the event that rename
        // produces is recognized as ours and not loaded back.
        self.config_watch.note_self_write(&bytes);
        if let Err(error) = config::write_bytes(&bytes) {
            self.config_watch.finish_self_write(false);
            self.report_error(
                tr("تعذر حفظ الإعدادات", "Could not save settings"),
                &error.to_string(),
            );
        } else {
            self.config_watch.finish_self_write(true);
        }
    }

    /// Apply a config.json change that did not come from the settings panel.
    ///
    /// Fields the file changed since the last load take the file's value.
    /// Every other field keeps the live panel value. The plan is
    /// `diff(live, merged)` via [`decide_reload`]. A bad file leaves
    /// `self.config` as it was. Font and color changes rebuild the renderer;
    /// when that renderer arrives, `relayout_active` resizes every PTY.
    /// Padding alone resizes with the metrics already on screen.
    fn apply_config_reload(&mut self, msg: config_watch::ReloadMsg) {
        // The merge runs on the JSON document, where panel edits also land.
        let decision = decide_reload(&self.json_config, self.settings.is_some(), msg);
        if let Some(error) = decision.load_error {
            self.config_load_error = Some(error.clone());
            self.config_notice = Some(ConfigNotice {
                text: config_watch::parse_error_notice(&error),
                until: None,
            });
            self.request_redraw();
            return;
        }
        self.config_load_error = None;
        // The running config also holds config.lua's overrides. A field the
        // file changed takes the file's value there too; every other field
        // keeps what is on screen. No script runs on a reload: a new hash in
        // `lua_approvals` is honoured by the confirm card or the next launch.
        let (runtime, _) =
            config_watch::merge_reload(&self.json_config, &self.config, &decision.config);
        let (plan, deferred) = plan_against_live(&self.config, &runtime);
        let decision = ReloadDecision {
            plan,
            deferred,
            ..decision
        };
        self.json_config = decision.config.clone();
        let language = decision.plan.language && runtime.lang() != self.config.lang();
        // the bar's side and width decide the gutter, so the grid moves
        let bar_moved = runtime.scrollbar != self.config.scrollbar
            || runtime.side_panel != self.config.side_panel;
        // renderer-stored appearance: a file edit rebuilds like a panel edit
        let appearance_changed = self.config.inactive_dim_alpha() != runtime.inactive_dim_alpha()
            || self.config.cursor_thickness_pct() != runtime.cursor_thickness_pct()
            || self.config.cursor_color_override() != runtime.cursor_color_override()
            || self.config.unfocused_cursor_hollow() != runtime.unfocused_cursor_hollow()
            || self.config.pane_border_px() != runtime.pane_border_px()
            || self.config.bold_as_bright_on() != runtime.bold_as_bright_on()
            || self.config.min_contrast() != runtime.min_contrast()
            || self.config.line_height() != runtime.line_height()
            || self.config.bold_weight() != runtime.bold_weight()
            || self.config.digit_shaping() != runtime.digit_shaping();
        let topmost_changed = self.config.always_on_top_on() != runtime.always_on_top_on();
        let title_mode_changed = self.config.tab_title_mode() != runtime.tab_title_mode();
        let (was, is) = (&self.config.side_panel, &runtime.side_panel);
        self.side.reconfigured(was, is, Instant::now());
        self.config = runtime;
        // #24: a title-mode change renames every tab from its focused pane.
        if title_mode_changed {
            for ti in 0..self.tabs.len() {
                self.refresh_tab_title(ti);
            }
        }
        // `profiles` is live: the picker, the palette and the next `-p`
        // lookup all read the rebuilt merged list. An elevated window never
        // merges custom profiles — their commands come from config.json.
        self.refresh_shell_profiles();
        self.reapply_image_limits();
        self.triggers = trigger::TriggerSet::compile(&self.config.triggers);
        // a forward whose spec left the config stops with it
        let gone: Vec<forwards::Spec> = self
            .forwards
            .iter()
            .map(|r| r.spec.clone())
            .filter(|spec| !self.config.ssh_forwards.contains(spec))
            .collect();
        for spec in gone {
            self.stop_forward(&spec);
        }
        if language {
            lang::set(self.config.lang());
            self.apply_icon();
        }
        if decision.plan.keybinds {
            self.keymap = keybinds::effective_map(&self.config);
        }
        if decision.plan.opacity {
            self.apply_opacity();
        }
        if topmost_changed {
            self.apply_always_on_top();
        }
        let rebuild = decision.plan.font || decision.plan.colors || appearance_changed;
        if rebuild {
            self.rebuild_renderer();
        } else if decision.plan.padding || decision.plan.hide_bar || bar_moved {
            self.relayout_active();
        }
        self.config_notice = reload_notice(decision.replaced, &decision.deferred);
        self.serve_ctl();
        self.request_redraw();
    }

    /// Image caps are live. The shared budget and every open pane pick up
    /// the file's `images` block; placements already drawn stay, and the
    /// next Sixel or Kitty image is charged against the new caps.
    fn reapply_image_limits(&mut self) {
        let limits = self.config.images.limits();
        self.image_budget.set_limits(limits);
        let limits = self.image_budget.limits();
        for tab in &self.tabs {
            for pane in &tab.panes {
                pane.session.apply_image_limits(limits);
            }
        }
    }

    fn report_config_load_error(&mut self) {
        if let Some(error) = &self.config_load_error {
            let detail = format!(
                "{}\n{}",
                error,
                tr(
                    "أصلح ملف config.json. بيان يُبقي آخر إعدادات سليمة ويعيد التحميل عند إصلاح الملف.",
                    "Fix config.json. Bayan is keeping the last good settings and will reload when the file is valid.",
                )
            );
            self.report_error(
                tr("تعذّر تحميل الإعدادات", "Could not load settings"),
                &detail,
            );
        }
    }

    fn close_settings(&mut self) {
        self.settings = None;
        self.settings_menu = None;
        self.settings_hover = None;
        if let Some(r) = self.renderer.as_mut() {
            r.tip = None;
            r.settings_scroll = 0; // next open starts at the top
        }
        self.save_config(); // persist on close
        self.request_redraw();
    }

    /// UI/UX 3c/3d: installed monospace fonts, Arabic-capable families (with
    /// Auto), or shell profile names — filtered by the dropdown's query. Free
    /// so the draw path can call it while holding the renderer borrow.
    fn menu_choices(
        r: Option<&render::Renderer>,
        profiles: &[shells::Shell],
        kind: u8,
        query: &str,
    ) -> Vec<String> {
        let all: Vec<String> = match kind {
            0 => r.map(|r| r.font_choices()).unwrap_or_default(),
            1 => {
                let mut v = vec![tr("تلقائي", "Auto").to_string()];
                v.extend(r.map(|r| r.arabic_font_choices()).unwrap_or_default());
                v
            }
            _ => profiles.iter().map(|s| s.name.clone()).collect(),
        };
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return all;
        }
        all.into_iter()
            .filter(|n| n.to_lowercase().contains(&q))
            .collect()
    }

    /// UI/UX 3c/3d: the filtered choice list for a dropdown kind.
    /// 3 = cursor colour presets, 4 = startup directory, 5 = language.
    fn settings_menu_items(&self, kind: u8, query: &str) -> Vec<String> {
        let all: Vec<String> = match kind {
            3 => config::CURSOR_COLOR_PRESETS
                .iter()
                .map(|(en, ar, _)| tr(ar, en).to_string())
                .collect(),
            4 => self.startup_dir_choices(),
            5 => return language_choices(query).into_iter().map(|c| c.1).collect(),
            _ => {
                return Self::menu_choices(
                    self.renderer.as_ref(),
                    &self.shell_profiles,
                    kind,
                    query,
                )
            }
        };
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            all
        } else {
            all.into_iter()
                .filter(|n| n.to_lowercase().contains(&q))
                .collect()
        }
    }

    /// The choice in force among `items` of the list `kind`.
    fn settings_menu_current(&self, kind: u8, items: &[String]) -> Option<usize> {
        let current = match kind {
            0 => self.config.font_family.clone().unwrap_or_else(|| {
                let r = self.renderer.as_ref();
                r.map(|r| r.family().to_string()).unwrap_or_default()
            }),
            1 => self
                .config
                .arabic_font
                .clone()
                .unwrap_or_else(|| tr("تلقائي", "Auto").into()),
            3 => self.cursor_color_label(),
            4 => self.startup_dir_label(),
            5 => language_choice_name(self.config.language.as_ref().map(|_| self.config.lang())),
            _ => self
                .shell_profiles
                .iter()
                .find(|s| s.command == self.config.shell_program())
                .map(|s| s.name.clone())
                .unwrap_or_default(),
        };
        items.iter().position(|n| *n == current)
    }

    fn open_settings_menu(&mut self, kind: u8) {
        let items = self.settings_menu_items(kind, "");
        let sel = self.settings_menu_current(kind, &items).unwrap_or(0);
        self.settings_menu = Some((
            kind,
            String::new(),
            sel,
            sel.saturating_sub(render::MENU_ROWS / 2)
                .min(items.len().saturating_sub(render::MENU_ROWS)),
        ));
        self.request_redraw();
    }

    fn apply_menu_choice(&mut self, name: &str) {
        let Some((kind, ..)) = self.settings_menu.clone() else {
            return;
        };
        match kind {
            0 => {
                self.remember(name.to_string(), |c, v| c.font_family = Some(v));
                self.rebuild_renderer();
            }
            1 => {
                self.remember(name.to_string(), |c, v| {
                    c.arabic_font = if v == tr("تلقائي", "Auto") {
                        None
                    } else {
                        Some(v)
                    }
                });
                self.rebuild_renderer();
            }
            3 => {
                if let Some((_, _, hex)) = config::CURSOR_COLOR_PRESETS
                    .iter()
                    .find(|(en, ar, _)| tr(ar, en) == name)
                {
                    self.remember(hex.map(str::to_string), |c, v| c.cursor_color = v);
                    self.rebuild_renderer();
                }
            }
            4 => {
                let value: Option<String> = if name == tr("افتراضي", "Default") {
                    None
                } else if name == tr("المنزل", "Home") {
                    std::env::var("USERPROFILE").ok()
                } else {
                    Some(name.to_string())
                };
                self.remember(value, |c, v| c.startup_dir = v);
            }
            5 => {
                if let Some((choice, _)) = language_choices("").into_iter().find(|(_, n)| n == name)
                {
                    self.set_language(choice);
                }
            }
            _ => {
                if let Some(p) = self.shell_profiles.iter().find(|s| s.name == name).cloned() {
                    self.remember(p.command.clone(), |c, v| c.shell = Some(v));
                }
            }
        }
        self.settings_menu = None;
        self.request_redraw();
    }

    /// Scroll an open dropdown by whole rows; the selection stays put.
    pub(crate) fn scroll_settings_menu(&mut self, rows: i32) {
        let Some((kind, query, ..)) = self.settings_menu.clone() else {
            return;
        };
        let n = self.settings_menu_items(kind, &query).len();
        if let Some(m) = self.settings_menu.as_mut() {
            m.3 =
                m.3.saturating_add_signed(rows as isize)
                    .min(n.saturating_sub(render::MENU_ROWS));
        }
        self.request_redraw();
    }

    /// Where the open list is, for clicks and for the pointer over it.
    pub(crate) fn settings_menu_box(&mut self, fw: usize, fh: usize) -> Option<MenuBox> {
        let (kind, query, _, scroll) = self.settings_menu.clone()?;
        let n = self.settings_menu_items(kind, &query).len();
        let r = self.renderer.as_mut()?;
        let lay = r.settings_layout(fw, fh, &self.settings_query);
        let anchor = render::Renderer::settings_menu_anchor(&lay, kind);
        Some(r.settings_menu_layout(fw, fh, anchor, n, scroll))
    }

    fn settings_menu_click(&mut self, px: f64, py: f64, fw: usize, fh: usize) {
        let Some(ml) = self.settings_menu_box(fw, fh) else {
            return;
        };
        if let Some(i) = ml.rows.iter().position(|&r| render::rect_hit(r, px, py)) {
            let Some((kind, query, ..)) = self.settings_menu.clone() else {
                return;
            };
            let items = self.settings_menu_items(kind, &query);
            if let Some(name) = items.get(ml.first + i) {
                self.apply_menu_choice(name);
            }
            return;
        }
        if !render::rect_hit(ml.card, px, py) {
            self.settings_menu = None;
            self.request_redraw();
        }
    }

    /// Text for the settings' search, or for the open list's.
    pub(crate) fn settings_type(&mut self, text: &str) {
        let Some((_, query, sel, scroll)) = self.settings_menu.as_mut() else {
            let query = format!("{}{text}", self.settings_query);
            self.search_settings(query);
            return;
        };
        let all = query.chars().chain(text.chars());
        *query = all.filter(|c| !c.is_control()).take(64).collect();
        (*sel, *scroll) = (0, 0);
        self.request_redraw();
    }

    fn settings_menu_input(&mut self, event: &KeyEvent) {
        let Some((kind, query, sel, scroll)) = self.settings_menu.clone() else {
            return;
        };
        let items = self.settings_menu_items(kind, &query);
        let n = items.len();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.settings_menu = None;
                self.request_redraw();
            }
            Key::Named(NamedKey::Enter) => {
                if let Some(name) = items.get(sel).cloned() {
                    self.apply_menu_choice(&name);
                }
            }
            Key::Named(NamedKey::ArrowDown) | Key::Named(NamedKey::ArrowUp) => {
                if n == 0 {
                    return;
                }
                let down = matches!(event.logical_key, Key::Named(NamedKey::ArrowDown));
                let sel = if down {
                    (sel + 1).min(n - 1)
                } else {
                    sel.saturating_sub(1)
                };
                let scroll = if sel < scroll {
                    sel
                } else if sel >= scroll + render::MENU_ROWS {
                    sel + 1 - render::MENU_ROWS
                } else {
                    scroll
                };
                if let Some(m) = self.settings_menu.as_mut() {
                    m.2 = sel;
                    m.3 = scroll.min(n.saturating_sub(render::MENU_ROWS));
                }
                self.request_redraw();
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(m) = self.settings_menu.as_mut() {
                    m.1.pop();
                    m.2 = 0;
                    m.3 = 0;
                }
                self.request_redraw();
            }
            Key::Character(c) => self.settings_type(c),
            _ => {}
        }
    }

    /// What a row of the settings shows now.
    fn setting_value(&self, row: Row) -> Value {
        let c = &self.config;
        let text = |v: String| Value::Text(v);
        let pick = |i: usize| Value::Pick(Some(i));
        fn place<T: PartialEq>(all: &[T], one: T) -> Value {
            Value::Pick(all.iter().position(|v| *v == one))
        }
        match row {
            Row::SystemTheme => Value::Pick(
                theme::appearance_highlight(c)
                    .and_then(|on| theme::APPEARANCE_SEGMENTS.iter().position(|v| *v == on)),
            ),
            Row::Theme => Value::Pick(self.active_theme()),
            Row::Opacity => text(format!("{}%", (c.opacity_level() * 100.0).round() as i32)),
            Row::Padding => text(c.padding_px().to_string()),
            // the family in use, not the one asked for
            Row::Font => text(
                self.renderer
                    .as_ref()
                    .map(|r| r.family().to_string())
                    .unwrap_or_default(),
            ),
            Row::FontSize => {
                let size = c.font_size.unwrap_or(render::DEFAULT_FONT_SIZE);
                text((size as i32).to_string())
            }
            Row::ArabicFont => text(
                self.renderer
                    .as_ref()
                    .and_then(|r| r.arabic_family().map(str::to_string))
                    .unwrap_or_else(|| tr("تلقائي", "Auto").to_string()),
            ),
            Row::LineHeight => text(format!("{}%", (c.line_height() * 100.0).round() as u32)),
            Row::BoldWeight => text(c.bold_weight().to_string()),
            Row::BoldBright => Value::On(c.bold_as_bright_on()),
            Row::Contrast => text(format!("{:.1}:1", c.min_contrast())),
            Row::Ligatures => Value::On(c.ligatures.unwrap_or(true)),
            Row::Digits => pick(c.digit_shaping() as usize),
            Row::Cursor => place(&config::CursorStyle::ALL, c.cursor()),
            Row::CursorColor => text(self.cursor_color_label()),
            Row::CursorThickness => text(format!("{}%", c.cursor_thickness_pct())),
            Row::CursorBlink => Value::On(c.cursor_blink_on()),
            Row::CursorTrail => Value::On(c.cursor_trail_on()),
            Row::CursorUnfocused => pick(usize::from(c.unfocused_cursor_hollow())),
            Row::NewTab => pick(usize::from(c.new_tab_after_current())),
            Row::TabTitle => pick(c.tab_title_mode() as usize),
            Row::HideBar => Value::On(c.hide_single_tab_on()),
            Row::DimPanes => text(c.inactive_dim_alpha().to_string()),
            Row::PaneBorder => text(c.pane_border_px().to_string()),
            Row::FocusMouse => Value::On(c.focus_follows_mouse_on()),
            Row::CopySelect => Value::On(c.copy_on_select_on()),
            Row::CopyTrim => Value::On(c.copy_trim_trailing_on()),
            Row::MiddlePaste => Value::On(c.middle_click_paste_on()),
            Row::PasteWarn => text(c.paste_warn_chars().to_string()),
            Row::WheelSpeed => text(format!(
                "{}%",
                (c.wheel_multiplier() * 100.0).round() as i32
            )),
            Row::AltScroll => Value::On(c.alt_screen_scroll_on()),
            Row::Scrollback => text(c.scrollback_lines().to_string()),
            Row::HideMouse => Value::On(c.hide_mouse_on_typing_on()),
            Row::OnClose => place(&keep::OnClose::ALL, c.on_close()),
            Row::ConfirmClose => Value::On(c.confirm_close_on()),
            Row::CmdTab => Value::On(c.tab_completion_on()),
            Row::CmdBranch => Value::On(c.git_branch_on()),
            Row::Bell => place(&render::BELL_SEGMENTS, c.bell_mode()),
            Row::Notify => Value::On(c.notifications_on()),
            Row::Shell => {
                text(shells::label_for(&self.shell_profiles, &c.shell_program()).to_string())
            }
            Row::StartDir => text(self.startup_dir_label()),
            Row::StartMode => place(&config::StartupMode::ALL, c.startup_mode()),
            Row::StartCols => text(c.startup_cols.unwrap_or(110).to_string()),
            Row::StartRows => text(c.startup_rows.unwrap_or(32).to_string()),
            Row::Topmost => Value::On(c.always_on_top_on()),
            Row::Fast => Value::On(c.fast_screen()),
        }
    }

    fn toggle_tab_completion(&mut self) {
        let on = !self.config.tab_completion_on();
        self.remember(on, |c, v| c.tab_completion = Some(v));
        self.save_config();
    }

    fn toggle_git_branch(&mut self) {
        let on = !self.config.git_branch_on();
        self.remember(on, |c, v| c.git_branch = Some(v));
        self.save_config();
    }

    /// Press part `part` of a row: a segment or a tile picks it, a stepper
    /// goes down (0) or up (1), a switch turns, a choice opens its list.
    fn change_setting(&mut self, row: Row, part: usize) {
        let dir = if part == 0 { -1 } else { 1 };
        match row {
            Row::SystemTheme => self.set_appearance(theme::APPEARANCE_SEGMENTS[part]),
            Row::Theme => self.apply_theme(part),
            Row::Opacity => self.change_opacity(dir),
            Row::Padding => self.change_padding(dir),
            Row::Font => self.open_settings_menu(0),
            Row::FontSize => self.change_font_size(dir),
            Row::ArabicFont => self.open_settings_menu(1),
            Row::LineHeight => self.change_line_height(dir),
            Row::BoldWeight => self.change_bold_weight(dir),
            Row::BoldBright => self.toggle_bold_as_bright(),
            Row::Contrast => self.change_min_contrast(dir),
            Row::Ligatures => self.toggle_ligatures(),
            Row::Digits => self.set_digit_shaping(part),
            Row::Cursor => self.set_cursor_style(config::CursorStyle::ALL[part]),
            Row::CursorColor => self.open_settings_menu(3),
            Row::CursorThickness => self.change_cursor_thickness(dir),
            Row::CursorBlink => self.toggle_blink(),
            Row::CursorTrail => {
                let on = !self.config.cursor_trail_on();
                self.remember(on, |c, v| c.cursor_trail = Some(v));
                if let Some(r) = self.renderer.as_mut() {
                    r.cursor_trail = on;
                }
            }
            Row::CursorUnfocused => self.set_unfocused_cursor(part == 1),
            Row::NewTab => self.set_new_tab_position(part == 1),
            Row::TabTitle => self.set_tab_title_mode(part),
            Row::HideBar => self.toggle_hide_bar(),
            Row::DimPanes => self.change_inactive_dim(dir),
            Row::PaneBorder => self.change_pane_border(dir),
            Row::FocusMouse => self.toggle_focus_follows_mouse(),
            Row::CopySelect => self.toggle_copy_on_select(),
            Row::CopyTrim => self.toggle_copy_trim_trailing(),
            Row::MiddlePaste => self.toggle_middle_click_paste(),
            Row::PasteWarn => self.change_paste_warn(dir),
            Row::WheelSpeed => self.change_wheel_speed(dir),
            Row::AltScroll => self.toggle_alt_screen_scroll(),
            Row::Scrollback => self.change_scrollback(dir),
            Row::HideMouse => self.toggle_hide_mouse_on_typing(),
            Row::OnClose => self.set_on_close(keep::OnClose::ALL[part]),
            Row::ConfirmClose => self.toggle_confirm_close(),
            Row::CmdTab => self.toggle_tab_completion(),
            Row::CmdBranch => self.toggle_git_branch(),
            Row::Bell => self.set_bell(render::BELL_SEGMENTS[part]),
            Row::Notify => self.toggle_notifications(),
            Row::Shell => self.open_settings_menu(2),
            Row::StartDir => self.open_settings_menu(4),
            Row::StartMode => self.set_startup_mode(config::StartupMode::ALL[part]),
            Row::StartCols => self.change_startup_cols(dir),
            Row::StartRows => self.change_startup_rows(dir),
            Row::Topmost => self.toggle_always_on_top(),
            Row::Fast => self.toggle_fast_screen(),
        }
        self.request_redraw();
    }

    /// Open `page` of the settings from its top. A search ends there.
    fn open_settings_page(&mut self, page: usize) {
        self.settings_query.clear();
        if let Some(r) = self.renderer.as_mut() {
            r.settings_page = page;
            r.settings_scroll = 0;
        }
        self.request_redraw();
    }

    /// Press what is at `spot` of the settings card.
    fn press_setting(&mut self, spot: Spot) {
        match spot {
            Spot::Outside | Spot::Close => self.close_settings(),
            Spot::Card | Spot::Search => {}
            Spot::Page(page) => self.open_settings_page(page),
            Spot::Language => self.open_settings_menu(5),
            Spot::Shortcuts => {
                // the shortcuts editor takes the stage; the settings save first
                self.close_settings();
                self.open_shortcuts();
            }
            Spot::Part(row, part) => self.change_setting(row, part),
        }
    }

    /// A click at (px, py) while the settings are open.
    fn settings_click(&mut self, px: f64, py: f64) {
        let Some((fw, fh)) = self.window.as_ref().map(|w| {
            let s = w.inner_size();
            (s.width as usize, s.height as usize)
        }) else {
            return;
        };
        if self.settings_menu.is_some() {
            self.settings_menu_click(px, py, fw, fh);
            return;
        }
        let Some(lay) = self
            .renderer
            .as_mut()
            .map(|r| r.settings_layout(fw, fh, &self.settings_query))
        else {
            return;
        };
        self.settings_focus = None; // the ring is the keyboard's
        self.press_setting(lay.hit(px, py));
    }

    /// Keyboard while the settings are open. Tab goes through the rows of the
    /// page and then the column of pages, up and down stay in one of the two,
    /// left and right change the row, Enter and Space press it, and typing
    /// searches. Esc only closes: every change is already live.
    fn settings_input(&mut self, event: &KeyEvent) {
        let Some((fw, fh)) = self.window.as_ref().map(|w| {
            let s = w.inner_size();
            (s.width as usize, s.height as usize)
        }) else {
            return;
        };
        if self.settings_menu.is_some() {
            self.settings_menu_input(event);
            return;
        }
        let Some((lay, page)) = self.renderer.as_mut().map(|r| {
            (
                r.settings_layout(fw, fh, &self.settings_query),
                r.settings_page,
            )
        }) else {
            return;
        };
        let Key::Named(key) = &event.logical_key else {
            if let Key::Character(c) = &event.logical_key {
                self.settings_type(c);
            }
            return;
        };
        let focus = self.settings_focus;
        match key {
            // the search first, then the card
            NamedKey::Escape if !self.settings_query.is_empty() => {
                self.search_settings(String::new());
            }
            NamedKey::Escape => self.close_settings(),
            NamedKey::PageDown => self.scroll_settings_page(1),
            NamedKey::PageUp => self.scroll_settings_page(-1),
            NamedKey::Home => self.scroll_settings_to(0),
            NamedKey::End => self.scroll_settings_to(i32::MAX),
            NamedKey::Tab | NamedKey::ArrowDown | NamedKey::ArrowUp => {
                let tab = *key == NamedKey::Tab;
                let back = *key == NamedKey::ArrowUp || (tab && self.modifiers.shift_key());
                let stops = if tab {
                    lay.stops(page)
                } else {
                    render::settings::arrow_stops(&lay, focus)
                };
                // up and down walk the themes before they leave them
                let step = if back { TileStep::Up } else { TileStep::Down };
                let next = match self.tile_focus(&lay, step).filter(|_| !tab) {
                    None => render::settings::next_stop(&stops, focus, back)
                        .map(|spot| self.entered(spot)),
                    tile => tile,
                };
                self.settings_focus = next;
                match next {
                    Some(Spot::Part(row, part)) => {
                        let query = &self.settings_query;
                        if let Some(r) = self.renderer.as_mut() {
                            if row.control() == Control::Tiles {
                                r.settings_reveal_part((fw, fh), query, row, part);
                            } else {
                                r.settings_reveal(fw, fh, query, row);
                            }
                        }
                    }
                    // walking the column shows each page
                    Some(Spot::Page(to)) if !tab => self.open_settings_page(to),
                    _ => {}
                }
                self.request_redraw();
            }
            NamedKey::ArrowLeft | NamedKey::ArrowRight => {
                let right = *key == NamedKey::ArrowRight;
                let onward = right != lang::rtl();
                match focus {
                    Some(Spot::Part(row, _)) if row.control() == Control::Tiles => {
                        let step = if onward {
                            TileStep::Onward
                        } else {
                            TileStep::Back
                        };
                        if let Some(Spot::Part(_, part)) = self.tile_focus(&lay, step) {
                            self.settings_focus = Some(Spot::Part(row, part));
                            if let Some(r) = self.renderer.as_mut() {
                                let query = &self.settings_query;
                                r.settings_reveal_part((fw, fh), query, row, part);
                            }
                        }
                    }
                    Some(Spot::Part(row, _)) => {
                        let value = self.setting_value(row);
                        let parts = lay.line(row).map_or(0, |l| l.parts.len());
                        if let Some(part) =
                            render::settings::arrow_part(row, &value, parts, right, onward)
                        {
                            self.change_setting(row, part);
                            if let Some(r) = self.renderer.as_mut() {
                                let query = &self.settings_query;
                                r.settings_reveal_part((fw, fh), query, row, part);
                            }
                        }
                    }
                    Some(Spot::Page(_)) if onward => {
                        let first = lay.lines.first().map(|l| Spot::Part(l.row, 0));
                        self.settings_focus = first.map(|spot| self.entered(spot));
                    }
                    _ => {}
                }
                self.request_redraw();
            }
            NamedKey::Enter | NamedKey::Space => match focus {
                // the theme the ring is on
                Some(Spot::Part(row, part)) if row.control() == Control::Tiles => {
                    self.change_setting(row, part);
                }
                Some(Spot::Part(row, _)) => {
                    let value = self.setting_value(row);
                    let parts = lay.line(row).map_or(0, |l| l.parts.len());
                    if let Some(part) = render::settings::enter_part(row, &value, parts) {
                        self.change_setting(row, part);
                    }
                }
                Some(Spot::Page(_)) => {
                    let first = lay.lines.first().map(|l| Spot::Part(l.row, 0));
                    self.settings_focus = first.map(|spot| self.entered(spot));
                    self.request_redraw();
                }
                Some(spot) => self.press_setting(spot),
                None if *key == NamedKey::Space => {
                    let query = format!("{} ", self.settings_query);
                    self.search_settings(query);
                }
                None => {}
            },
            NamedKey::Backspace => {
                let mut query = self.settings_query.clone();
                query.pop();
                self.search_settings(query);
            }
            _ => {}
        }
    }

    /// The theme an arrow goes to from the one the keyboard is on. `None` off
    /// the themes and at their ends.
    fn tile_focus(&self, lay: &render::settings::Layout, step: TileStep) -> Option<Spot> {
        let Some(Spot::Part(row, at)) = self.settings_focus else {
            return None;
        };
        if row.control() != Control::Tiles {
            return None;
        }
        let to = render::settings::tile_from(lay.line(row)?, at, step)?;
        Some(Spot::Part(row, to))
    }

    /// Where the keyboard lands on coming to `spot`: among the themes, on the
    /// one in use.
    fn entered(&self, spot: Spot) -> Spot {
        match spot {
            Spot::Part(row, _) if row.control() == Control::Tiles => {
                match self.setting_value(row) {
                    Value::Pick(Some(i)) => Spot::Part(row, i),
                    _ => spot,
                }
            }
            _ => spot,
        }
    }

    /// Look for `query` among the names of every setting, from the top.
    fn search_settings(&mut self, query: String) {
        self.settings_query = query.chars().filter(|c| !c.is_control()).take(64).collect();
        self.settings_focus = None;
        if let Some(r) = self.renderer.as_mut() {
            r.settings_scroll = 0;
        }
        self.request_redraw();
    }

    /// Cockpit row under the pointer (needs renderer + tab count).
    fn cockpit_row_hit(&self, pos: PhysicalPosition<f64>) -> Option<usize> {
        let r = self.renderer.as_ref()?;
        let w = self.window.as_ref()?;
        let px = w.inner_size();
        r.cockpit_row_at(
            px.width as usize,
            px.height as usize,
            (self.tabs.len(), self.cockpit_sel),
            (pos.x, pos.y),
        )
    }

    /// One cockpit row per tab: focused pane's command or idle directory.
    fn cockpit_entries(&self) -> Vec<render::CockpitEntry> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let (status, badges) = t
                    .panes
                    .get(t.focused)
                    .map(|p| {
                        let f = &p.frame;
                        // BAYAN-012: running_cmd is screen text and the cwd
                        // a program report; both go through chrome_text
                        let said = t
                            .status()
                            .and_then(|s| status::line(s, &chrome_text(&f.running_cmd)));
                        let status = if let Some(said) = said {
                            said
                        } else if !f.running_cmd.is_empty() {
                            format!("▶ {}", chrome_text(&f.running_cmd))
                        } else if let Some(cwd) = &f.cwd {
                            format!("{} · {}", tr("خامل", "idle"), chrome_text(cwd))
                        } else {
                            tr("خامل", "idle").to_string()
                        };
                        let badges = session_status_badges(&p.session.identity(), p.issues.len());
                        (status, badges)
                    })
                    .unwrap_or_default();
                let status = format!("{status}{badges}");
                let n = t.panes.len();
                let status = if n > 1 {
                    format!("{status}   ({n} {})", tr("لوحات", "panes"))
                } else {
                    status
                };
                render::CockpitEntry {
                    // the cockpit spans every group, so with more than one
                    // it says which group each agent's tab lives in
                    title: if self.groups.len() > 1 {
                        format!("{} · {}", self.groups.label(t.group), t.label())
                    } else {
                        t.label()
                    },
                    icon: t.icon(),
                    status,
                    busy: t.busy(i == self.active),
                    // in this list of all agents the active one counts too
                    attention: t.wants_you(false),
                    active: i == self.active,
                    progress: t.progress(),
                }
            })
            .collect()
    }

    /// Pixels the open side panel takes from the panes.
    fn side_width(&self) -> i32 {
        let (Some(r), Some(w)) = (self.renderer.as_ref(), self.window.as_ref()) else {
            return 0;
        };
        if !self.config.side_panel.open {
            return 0;
        }
        let win_w = w.inner_size().width as i32;
        self.config.side_panel.width_px(win_w, r.scale())
    }

    /// The list the panel shows. An administrator window has fewer.
    fn side_section(&self) -> side::Section {
        let section = self.config.side_panel.section();
        if side::Section::all(self.elevated).contains(&section) {
            section
        } else {
            side::Section::Tabs
        }
    }

    fn side_geo(&self) -> Option<(side::Geo, side::Section)> {
        let width = self.side_width();
        let (r, w) = (self.renderer.as_ref()?, self.window.as_ref()?);
        let section = self.side_section();
        let size = (w.inner_size().width as i32, w.inner_size().height as i32);
        (width > 0).then(|| (r.side_geo(width, size, section, self.elevated), section))
    }

    fn side_count(&self) -> usize {
        match self.side_section() {
            side::Section::Tabs => self.tabs.len(),
            _ => self.side.rows.len(),
        }
    }

    pub(crate) fn side_at(&self, pos: PhysicalPosition<f64>) -> Option<side::Hit> {
        let (geo, section) = self.side_geo()?;
        geo.hit(section, self.side_count(), self.side.scroll, pos.x, pos.y)
    }

    /// The button and Ctrl+F8: show the panel, or hide it.
    fn toggle_side(&mut self) {
        let mut panel = self.config.side_panel.clone();
        panel.open = !panel.open;
        self.remember(panel, |c, v| c.side_panel = v);
        self.side.hover = None;
        self.side.sel = None;
        self.side.now(Instant::now());
        self.relayout_active();
        self.save_side();
        self.request_redraw();
    }

    /// Ctrl+Shift+F8: the keyboard goes to the panel, which opens if it is
    /// closed, and back to the terminal the second time.
    fn focus_side(&mut self) {
        if self.side.sel.is_some() {
            self.leave_side();
            return;
        }
        if !self.config.side_panel.open {
            self.toggle_side();
        }
        let on_tabs = self.side_section() == side::Section::Tabs;
        self.select_side(if on_tabs { self.active } else { 0 });
    }

    /// The keys are the terminal's again.
    pub(crate) fn leave_side(&mut self) {
        if self.side.sel.take().is_some() {
            self.request_redraw();
        }
    }

    fn select_side(&mut self, row: usize) {
        self.side.sel = Some(row);
        if let Some((geo, _)) = self.side_geo() {
            self.side.scroll = geo.reveal(row, self.side.scroll);
        }
        self.request_redraw();
    }

    /// A key while the keyboard is in the panel. Esc goes back to the
    /// terminal, and so does a shortcut, which then does its own work.
    pub(crate) fn side_input(&mut self, event: &KeyEvent, el: &ActiveEventLoop) {
        use side::{Across, Hit, Move, Section};
        let Some((geo, section)) = self.side_geo() else {
            self.leave_side();
            return;
        };
        let m = self.modifiers;
        let (ctrl, shift, alt) = (m.control_key(), m.shift_key(), m.alt_key());
        if ctrl || alt {
            if keyroute::overlay_chord(event.physical_key, ctrl, shift).is_some() {
                self.leave_side();
                self.open_palette(String::new());
            } else if self.keymap_key(event, ctrl, shift, alt, el) {
                self.leave_side();
            }
            return;
        }
        let count = self.side_count();
        let at = self.side.sel.unwrap_or(0).min(count.saturating_sub(1));
        let go = |to| Some(side::step(at, to, count, geo.page()));
        let Key::Named(key) = event.logical_key else {
            return;
        };
        let to = match key {
            NamedKey::ArrowUp => go(Move::Up),
            NamedKey::ArrowDown => go(Move::Down),
            NamedKey::PageUp => go(Move::PageUp),
            NamedKey::PageDown => go(Move::PageDown),
            NamedKey::Home => go(Move::First),
            NamedKey::End => go(Move::Last),
            NamedKey::ArrowLeft | NamedKey::ArrowRight if section == Section::Files => {
                let inward = (key == NamedKey::ArrowLeft) == lang::rtl();
                match side::across(&self.side.rows, at, inward) {
                    Across::Go(row) => Some(row),
                    Across::Toggle => {
                        self.side_click(Hit::Row(at), el);
                        None
                    }
                    Across::Stay => None,
                }
            }
            NamedKey::Tab => {
                let step = if shift { -1 } else { 1 };
                let i = geo.shown.iter().position(|&s| s == section).unwrap_or(0);
                let next = keyroute::cycle(i, step, geo.shown.len());
                self.side_click(Hit::Section(geo.shown[next]), el);
                None
            }
            NamedKey::Enter if at < count => {
                if section == Section::Tabs {
                    self.leave_side();
                }
                self.side_click(Hit::Row(at), el);
                None
            }
            NamedKey::Space => {
                self.side_insert(at);
                None
            }
            NamedKey::Delete if section == Section::Tabs && at < count => {
                self.request_close_tab(at, el);
                None
            }
            NamedKey::Escape => {
                self.leave_side();
                None
            }
            _ => None,
        };
        if let Some(row) = to {
            self.select_side(row);
        }
    }

    /// The panel for the screen reader: the rows on screen.
    fn reader_side(&self) -> Option<screen_reader::SideItem> {
        let (geo, section) = self.side_geo()?;
        let count = self.side_count();
        let first = (self.side.scroll / geo.row_h.max(1)).max(0) as usize;
        let rows = (first..count.min(first + geo.page() + 2))
            .map(|i| {
                if section == side::Section::Tabs {
                    return (i, self.tabs[i].label(), 0, None);
                }
                let row = &self.side.rows[i];
                let name = chrome_text(&row.name);
                match row.kind {
                    side::Kind::Folder { open } => (i, name, row.depth, Some(open)),
                    side::Kind::Change(letter) => (i, format!("{name}, {letter}"), 0, None),
                    side::Kind::File | side::Kind::Note | side::Kind::Trust => {
                        (i, name, row.depth, None)
                    }
                }
            })
            .collect();
        Some(screen_reader::SideItem {
            name: section.label().to_string(),
            rows,
            count,
            selected: self.side.sel.map(|at| at.min(count.saturating_sub(1))),
        })
    }

    /// The panel's state is not worth an error card: an administrator window
    /// and a broken config.json keep it for this run only.
    fn save_side(&mut self) {
        if elevate::may_write_bayan(self.elevated) && self.config_load_error.is_none() {
            self.save_config();
        }
    }

    fn drag_side_edge(&mut self, x: f64) {
        let Some(scale) = self.renderer.as_ref().map(|r| r.scale()) else {
            return;
        };
        let win_w = self.window.as_ref().map_or(0, |w| w.inner_size().width);
        let x = if lang::rtl() { f64::from(win_w) - x } else { x };
        let mut panel = self.config.side_panel.clone();
        panel.drag_to(x, scale);
        if panel != self.config.side_panel {
            self.remember(panel, |c, v| c.side_panel = v);
            self.relayout_active();
            self.request_redraw();
        }
    }

    fn side_click(&mut self, hit: side::Hit, el: &ActiveEventLoop) {
        match hit {
            side::Hit::Edge => self.side.dragging = true,
            side::Hit::Section(section) => {
                if section != self.side_section() {
                    let mut panel = self.config.side_panel.clone();
                    panel.set_section(section);
                    self.remember(panel, |c, v| c.side_panel = v);
                    self.side.section_changed(Instant::now());
                    self.save_side();
                }
            }
            side::Hit::Row(i) if self.side_section() == side::Section::Tabs => self.switch_tab(i),
            side::Hit::Row(i) => {
                let Some(row) = self.side.rows.get(i).cloned() else {
                    return;
                };
                match row.kind {
                    side::Kind::Folder { .. } => self.side.toggle(&row.path, Instant::now()),
                    side::Kind::File | side::Kind::Change(_) => self.edit_local_file(&row.path),
                    side::Kind::Trust => {
                        let mut panel = self.config.side_panel.clone();
                        panel.trust(&row.path);
                        self.remember(panel, |c, v| c.side_panel = v);
                        self.side.now(Instant::now());
                        self.save_side();
                    }
                    side::Kind::Note => {}
                }
            }
            side::Hit::Close(i) => self.request_close_tab(i, el),
            side::Hit::Blank => {}
        }
        self.request_redraw();
    }

    /// A right click on a file writes its path at the prompt, as dropping the
    /// file on the pane would.
    fn side_insert(&mut self, i: usize) {
        if self.side_section() == side::Section::Tabs {
            return;
        }
        let row = self.side.rows.get(i);
        if let Some(path) = row
            .filter(|row| !matches!(row.kind, side::Kind::Note | side::Kind::Trust))
            .map(|row| row.path.clone())
        {
            self.drop_file(&path);
            self.request_redraw();
        }
    }

    fn scroll_side(&mut self, by: i32) {
        let Some((geo, _)) = self.side_geo() else {
            return;
        };
        let to = (self.side.scroll - by).clamp(0, geo.max_scroll(self.side_count()));
        if to != self.side.scroll {
            self.side.scroll = to;
            self.side.hover = self.side_at(self.cursor_pos);
            self.request_redraw();
        }
    }

    /// The section's name, or the whole path of a row.
    fn side_tip(&self, pos: PhysicalPosition<f64>) -> Option<(render::Rect, String)> {
        let (geo, section) = self.side_geo()?;
        match self.side_at(pos)? {
            side::Hit::Section(s) => {
                let i = geo.shown.iter().position(|&shown| shown == s)?;
                Some((geo.sections[i], s.label().to_string()))
            }
            // only what is cut short: a card over the list hides the next rows
            side::Hit::Row(i) if section != side::Section::Tabs => {
                let row = self.side.rows.get(i)?;
                let cut = self.renderer.as_ref()?.side_row_cut(&geo, row);
                let path = chrome_text(&row.path.display().to_string());
                cut.then(|| (geo.row(i, self.side.scroll), path))
            }
            _ => None,
        }
    }

    /// Ask for a new list when it is time. Returns when to wake for the next.
    fn step_side(&mut self, now: Instant) -> Option<Instant> {
        let section = self.side_section();
        if !self.config.side_panel.open || section == side::Section::Tabs {
            return None;
        }
        self.side.follow(self.focused_pane_id(), now);
        let due = self.side.deadline()?;
        if now < due {
            return Some(due);
        }
        let roots = self.session().map(|s| s.cwds()).unwrap_or_default();
        let proxy = self.proxy.clone();
        let panel = self.config.side_panel.clone();
        self.side.ask(section, roots, panel, || {
            side::start(move |reply| proxy.send_event(UserEvent::Side(reply)).is_ok())
        });
        None
    }

    fn side_answered(&mut self, reply: side::Reply) {
        let section = self.side_section();
        if self.side.answered(reply, section, Instant::now()) {
            if let Some((geo, _)) = self.side_geo() {
                self.side.scroll = self.side.scroll.min(geo.max_scroll(self.side_count()));
            }
            self.request_redraw();
        }
    }

    /// Keyboard handling while the cockpit is open.
    fn cockpit_input(&mut self, event: &KeyEvent) {
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => self.cockpit = false,
            Key::Named(NamedKey::Enter) => {
                self.cockpit = false;
                let sel = self.cockpit_sel;
                self.switch_tab(sel);
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.cockpit_sel = self.cockpit_sel.saturating_sub(1);
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.cockpit_sel = (self.cockpit_sel + 1).min(self.tabs.len().saturating_sub(1));
            }
            _ => {}
        }
        self.request_redraw();
    }

    /// Scroll to the previous (dir<0) or next command prompt (OSC 133 marks).
    fn jump_command(&mut self, dir: i32) {
        let Some(s) = self.session() else { return };
        s.jump_to_command(dir);
        if let Some(id) = self.focused_pane_id() {
            self.drop_smooth(id);
        }
        self.invalidate_focused_links();
        self.request_redraw();
    }

    /// Whether a scrolled-back pane may cover its first row with the command.
    /// Not while that row can be what the user is after: a search hit, a
    /// hint label, the end of a selection being dragged.
    fn sticky_on(&self) -> bool {
        self.config.sticky_command_on()
            && self.search.is_none()
            && self.hints.is_none()
            && !self.mouse.selecting
    }

    /// The kept command line under `pos`: its pane and the command's row.
    pub(crate) fn sticky_at(&self, pos: PhysicalPosition<f64>) -> Option<(usize, u64)> {
        if !self.sticky_on() || self.overlay_blocks_mouse() {
            return None;
        }
        let cell_h = self.renderer.as_ref()?.cell_h;
        let tab = self.tabs.get(self.active)?;
        let rects = self.pane_rects();
        let (i, rect) = rects.iter().enumerate().find(|(_, rect)| {
            render::rect_hit(render::sticky_rect(**rect, cell_h), pos.x, pos.y)
        })?;
        if !rect_visible(rect) {
            return None;
        }
        let frame = &tab.panes.get(i)?.frame;
        let sticky = frame.sticky.as_ref().filter(|_| !frame.vi_mode)?;
        Some((i, sticky.abs))
    }

    /// A click on the kept command line: focus its pane and show the command.
    pub(crate) fn back_to_command(&mut self, pane: usize, abs: u64) {
        self.focus_pane_at(pane);
        self.sync_focus(None);
        let Some(s) = self.session() else { return };
        s.scroll_to_abs(abs);
        if let Some(id) = self.focused_pane_id() {
            self.drop_smooth(id);
        }
        self.invalidate_focused_links();
        self.request_redraw();
    }

    fn focused_pane(&self) -> Option<&Pane> {
        let tab = self.tabs.get(self.active)?;
        tab.panes.get(tab.focused)
    }

    fn focused_pane_mut(&mut self) -> Option<&mut Pane> {
        let tab = self.tabs.get_mut(self.active)?;
        tab.panes.get_mut(tab.focused)
    }

    /// The focused pane's session in the active tab.
    fn session(&self) -> Option<&Session> {
        self.focused_pane().map(|pane| &pane.session)
    }

    fn session_mut(&mut self) -> Option<&mut Session> {
        self.focused_pane_mut().map(|pane| &mut pane.session)
    }

    /// OSC 52 may write only from the focused pane of the active tab.
    fn osc52_pane_is_focused(&self, id: u64) -> bool {
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        let ids: Vec<u64> = tab.panes.iter().map(|p| p.id).collect();
        crate::osc52_pane_is_focused(&[(tab.focused, ids.as_slice())], 0, id)
    }

    /// (tab index, pane index) for a pane id, wherever it lives.
    fn find_pane(&self, id: u64) -> Option<(usize, usize)> {
        for (ti, t) in self.tabs.iter().enumerate() {
            if let Some(pi) = t.panes.iter().position(|p| p.id == id) {
                return Some((ti, pi));
            }
        }
        None
    }

    /// Rebuild the picker's list from the detected inventory and the current
    /// `config.profiles`. Custom profiles never merge into an elevated window:
    /// their command lines are read from a file a standard user can write.
    fn refresh_shell_profiles(&mut self) {
        let custom: &[config::ProfileConfig] = if self.elevated {
            &[]
        } else {
            &self.config.profiles
        };
        self.shell_profiles = profiles::merge(&self.detected_shells, custom);
        // An already-open palette must not keep offering a profile that was
        // just removed from the file, or a command that has since changed.
        let rows: Vec<_> = self
            .shell_profiles
            .iter()
            .map(|shell| {
                (
                    PaletteRow::Shell(shell.token()),
                    format!(
                        "{} — {}",
                        tr("تبويب جديد", "New tab"),
                        shell.display_label()
                    ),
                )
            })
            .collect();
        if let Some(palette) = self.palette.as_mut() {
            palette.pressed = None;
            palette
                .extras
                .retain(|(row, _)| !matches!(row, PaletteRow::Shell(_)));
            palette.extras.extend(rows);
        }
    }

    fn set_detected_shells(&mut self, detected: Vec<shells::Shell>) {
        self.detected_shells = detected;
        self.refresh_shell_profiles();
        if let Err(error) = jumplist::refresh(
            &self.shell_profiles,
            elevate::may_write_bayan(self.elevated),
        ) {
            eprintln!("bayan: jump list: {error}");
        }
        self.shell_profiles_ready = true;
        self.bump_reader();
        self.start_sessions();
        self.request_redraw();
    }

    fn spawn_pane(&mut self, cwd: Option<&str>) -> Option<Pane> {
        // A split inherits the focused pane's profile: same shell, same extra
        // environment. Its `cwd` still follows the pane being split, so a
        // profile's starting folder does not keep pulling the split back.
        let profile = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.panes.get(tab.focused))
            .and_then(|pane| pane.profile.clone())
            .or_else(|| self.start_profile.clone());
        match profile {
            Some(profile) => {
                let command = profile.command.clone();
                self.spawn_pane_launch(cwd, &command, None, Some(&profile))
            }
            None => {
                let shell = self.spawn_shell();
                self.spawn_pane_command(cwd, &shell, None)
            }
        }
    }

    /// The shell a new tab starts. Elevated windows use the profile this
    /// process already resolved from its own detection, never `config.shell`.
    fn spawn_shell(&self) -> String {
        elevate::spawn_shell_command(
            self.elevated,
            self.start_profile.as_ref().map(|p| p.command.as_str()),
            &self.shell_profiles,
            &self.config.shell_program(),
        )
    }

    fn spawn_pane_command(
        &mut self,
        cwd: Option<&str>,
        command: &str,
        raw: Option<&[String]>,
    ) -> Option<Pane> {
        self.spawn_pane_launch(cwd, command, raw, None)
    }

    fn spawn_pane_launch(
        &mut self,
        cwd: Option<&str>,
        command: &str,
        raw: Option<&[String]>,
        profile: Option<&shells::Shell>,
    ) -> Option<Pane> {
        let id = self.next_id;
        self.next_id += 1;
        let env = profile.map(|p| p.env.as_slice()).unwrap_or(&[]);
        let started = match telnet::pane_target(command) {
            Some((host, port)) => {
                let size = (self.size.cols as u16, self.size.rows as u16);
                self.session_from_io(id, command, telnet::connect(host, port, size))
            }
            None => Session::spawn(
                self.size,
                self.proxy.clone(),
                id,
                cwd,
                self.config.scrollback_lines(),
                command,
                self.config.kitty_protocol_on(),
                raw,
                self.elevated,
                Arc::clone(&self.image_budget),
                self.config.shell_integration_on(),
                &self.config.aliases,
                env,
            ),
        };
        match started {
            Ok(session) => Some(Pane {
                id,
                session,
                frame: pane_frame::PaneFrame::new(),
                visual_selection: None,
                command: command.to_string(),
                profile: profile.cloned(),
                last_output: None,
                progress: None,
                status: None,
                issues: Vec::new(),
                pass_lock: false,
                awake: awake::Wish::Nothing,
                ended: None,
                born: Instant::now(),
                mux: None,
            }),
            Err(e) => {
                self.report_error(
                    tr("تعذر تشغيل الطرفية", "Could not start the shell"),
                    &format!("{command}\n{e}"),
                );
                None
            }
        }
    }

    fn spawn_tab(&mut self, cwd: Option<String>) {
        // The global startup directory is the first tab's default folder.
        // Later tabs inherit the active pane's cwd; restored sessions pass
        // their own saved cwds through spawn_tab_command and never reach this.
        let cwd = cwd.or_else(|| {
            if self.tabs.is_empty() {
                self.config.startup_dir()
            } else {
                None
            }
        });
        if let Some(profile) = self.start_profile.clone() {
            let cwd = profile.cwd.clone().or(cwd);
            let command = profile.command.clone();
            self.spawn_tab_profile(cwd, &command, None, None, Some(profile));
            return;
        }
        // A configured `match` can choose the profile for this folder or the
        // SSH host the active pane is on. No rule, no switch: the ordinary
        // configured shell stays the default.
        let effective = cwd
            .clone()
            .or_else(|| self.session().and_then(|s| s.spawn_cwd()));
        if let Some(profile) = self.auto_profile_for(effective.as_deref()) {
            let cwd = profile.cwd.clone().or(effective);
            let command = profile.command.clone();
            let name = Some(profile.name.clone());
            self.spawn_tab_profile(cwd, &command, None, name, Some(profile));
            return;
        }
        let shell = self.spawn_shell();
        self.spawn_tab_command(cwd, &shell, None);
    }

    /// The first custom profile whose automatic rules match this new tab.
    /// The active pane supplies its SSH host/user, or the local user and
    /// machine name for an ordinary shell.
    fn auto_profile_for(&self, cwd: Option<&str>) -> Option<shells::Shell> {
        let identity = self.session().map(|s| s.identity()).unwrap_or_default();
        profiles::auto_profile(
            &self.shell_profiles,
            cwd,
            identity.host.as_deref(),
            identity.user.as_deref(),
        )
        .cloned()
    }

    /// Second tab, then back to the first so the new one is background.
    /// The command matches `-- argv` when that is how this process started,
    /// so the probe's `cmd /d /q` is the busy tab too.
    fn arm_idle_busy(&mut self) {
        self.spawn_start_like_tab();
        if self.tabs.len() >= 2 {
            self.switch_tab(0);
        }
        self.idle_busy = true;
    }

    /// A tab running this process's `-- argv` when it started with one, else
    /// the configured shell. The probes' extra tabs are `cmd /d /q` too.
    fn spawn_start_like_tab(&mut self) {
        if let Some(argv) = self.start_command.clone() {
            let command = argv.join(" ");
            self.spawn_tab_command(None, &command, Some(&argv));
        } else {
            self.spawn_tab(None);
        }
    }

    /// Keep the background tab inside `Tab::busy`'s 2s window and push a
    /// BEL plus a command, so wakeup and the bell path both stay live.
    fn pump_idle_busy(&mut self) {
        if !self.idle_busy || self.tabs.len() < 2 {
            return;
        }
        let now = Instant::now();
        if self.busy_at.is_some_and(|at| now < at) {
            return;
        }
        self.busy_at = Some(now + BUSY_PUMP);
        let Some(ti) = (0..self.tabs.len()).find(|&i| i != self.active) else {
            return;
        };
        let Some(pane) = self.tabs[ti].panes.first_mut() else {
            return;
        };
        pane.last_output = Some(now);
        pane.session.write(b"\x07echo busy\r");
    }

    /// `(Some(backspace), wake)` when a key is due. `wake` is the next time
    /// `about_to_wait` must run, whether or not a key was sent.
    fn poll_tap(&mut self) -> (Option<bool>, Option<Instant>) {
        let ready = self.renderer.is_some() && self.first_output;
        let last = self.last_pty;
        let now = Instant::now();
        let Some(plan) = self.tap.as_mut() else {
            return (None, None);
        };
        match plan.poll(now, ready, last) {
            None => (None, None),
            Some(TapStep::Wait(at)) => (None, Some(at)),
            Some(TapStep::Send { backspace, wake }) => (Some(backspace), wake),
        }
    }

    fn spawn_tab_command(&mut self, cwd: Option<String>, command: &str, raw: Option<&[String]>) {
        self.spawn_tab_named(cwd, command, raw, None);
    }

    fn spawn_tab_named(
        &mut self,
        cwd: Option<String>,
        command: &str,
        raw: Option<&[String]>,
        name: Option<String>,
    ) {
        self.spawn_tab_profile(cwd, command, raw, name, None);
    }

    /// The spawn every tab shares, plus the profile it came from. `cwd` has
    /// already been decided by the caller (an explicit `-d` beats a profile's
    /// folder; a profile's folder beats the inherited one).
    fn spawn_tab_profile(
        &mut self,
        cwd: Option<String>,
        command: &str,
        raw: Option<&[String]>,
        name: Option<String>,
        profile: Option<shells::Shell>,
    ) {
        let cwd_for_spawn = cwd.as_deref().and_then(term::accept_local_cwd);
        match self.spawn_pane_launch(cwd_for_spawn.as_deref(), command, raw, profile.as_ref()) {
            Some(pane) => self.adopt_tab_profile(cwd, pane, name, profile),
            // The group this tab was being made for is not kept for the
            // next one: no tab opened in it.
            None => self.spawn_group = None,
        }
    }

    /// Put `pane` in a new tab in the group on screen. `name` wins over the
    /// folder title (an SSH tab is named for the host).
    fn adopt_tab(&mut self, cwd: Option<String>, pane: Pane, name: Option<String>) {
        self.adopt_tab_profile(cwd, pane, name, None);
    }

    fn adopt_tab_profile(
        &mut self,
        cwd: Option<String>,
        pane: Pane,
        name: Option<String>,
        profile: Option<shells::Shell>,
    ) {
        // Same gate as spawn: a restored UNC path must not become the tab
        // title either. accept_local_cwd does not touch the filesystem.
        let cwd = cwd.and_then(|c| term::accept_local_cwd(&c));
        let dir_title = cwd
            .as_deref()
            .and_then(|c| c.rsplit(['\\', '/']).next().map(str::to_string))
            .unwrap_or_else(|| tr("بيان", "Bayan").to_string());
        // #24: the tab title mode picks folder (default), command or shell.
        let title = match self.config.tab_title_mode() {
            config::TabTitleMode::Dir => dir_title,
            config::TabTitleMode::Command => pane.command.clone(),
            config::TabTitleMode::Shell => shell_program_name(&pane.command),
        };
        // a new tab joins the group on screen, or the one being made for it
        let group = self
            .spawn_group
            .take()
            .unwrap_or_else(|| self.active_group());
        // this becomes the active tab without switch_tab, so a button
        // held on the previous tab has to go up first
        self.abandon_mouse();
        // `new_tab_position` lands it after the tab on screen, or appends
        // at the end (the historical behavior).
        let at = groups::insert_index(
            self.config.new_tab_after_current(),
            self.active,
            self.tabs.len(),
        );
        self.tabs.insert(
            at,
            Tab {
                group,
                panes: vec![pane],
                layout: layout::Node::single(),
                focused: 0,
                title,
                name: name.and_then(|n| clean_tab_name(&n)),
                attention: false,
                broadcast: false,
                zoomed: false,
                profile,
                color: None,
            },
        );
        self.active = at;
        self.mru.inserted(at);
        if matches!(
            self.pending_close,
            Some(CloseTarget::Pane(..)) | Some(CloseTarget::Tab(_))
        ) {
            // the card names a tab by its place, and the places moved
            self.pending_close = None;
        }
        self.enter_tab();
        self.relayout_active();
        self.sync_focus(None);
        let index = self.active.to_string();
        // A tab the user opened, not bytes from the pane.
        self.emit_lua_event("tab-opened", &[("index", &index)]);
    }

    /// `mux.enabled` is the only way here. While it is false this returns
    /// before any pipe probe or `bayan --mux-server` spawn, the same branch
    /// `connect_if_enabled` tests.
    fn ensure_mux(&mut self) -> bool {
        if !mux::mux_may_run(self.config.mux_enabled(), elevate::process_is_elevated()) {
            return false;
        }
        if self.mux_client.as_ref().is_some_and(|c| c.is_alive()) {
            return true;
        }
        self.mux_client = mux::connect_or_spawn(true).ok();
        self.mux_client.as_ref().is_some_and(|c| c.is_alive())
    }

    fn open_snippets_menu(&mut self) {
        if self.config.snippets.is_empty() {
            let title = tr("لا قصاصات محفوظة", "No saved snippets");
            self.report_error(
                title,
                tr("أضف قصاصة في ملف الإعداد", "Add a snippet in config.json"),
            );
            return;
        }
        let rows = self
            .config
            .snippets
            .iter()
            .map(|s| {
                let name = if s.name.is_empty() {
                    s.text.clone()
                } else {
                    s.name.clone()
                };
                (PaletteRow::Snippet(s.text.clone()), name)
            })
            .collect();
        self.open_palette_rows(PaletteMode::Snippets, String::new(), rows);
    }

    /// This window's clipboard history, newest first. Selecting an entry
    /// raises the same confirm card a snippet does — never a direct write.
    fn open_paste_history_menu(&mut self) {
        if self.paste_history.is_empty() {
            let title = tr("لا سجل لصق بعد", "No paste history yet");
            self.report_error(
                title,
                tr(
                    "الصق نصًا أولًا ليُحفظ هنا",
                    "Paste some text first and it is remembered here",
                ),
            );
            return;
        }
        let rows = self
            .paste_history
            .iter()
            .map(|text| {
                (
                    PaletteRow::PasteHistoryEntry(text.clone()),
                    term::paste_preview(text, 48),
                )
            })
            .collect();
        self.open_palette_rows(PaletteMode::PasteHistory, String::new(), rows);
    }

    fn open_paste_transform_menu(&mut self) {
        let rows = paste::Transform::ALL
            .into_iter()
            .map(|t| (PaletteRow::PasteTransform(t), t.label().to_string()))
            .collect();
        self.open_palette_rows(PaletteMode::PasteTransform, String::new(), rows);
    }

    /// Apply a transform to the clipboard. The result always waits on the
    /// confirm card, so the encoded or quoted text is visible before Enter
    /// sends it; a failure is an error card, never a partial write.
    fn apply_paste_transform(&mut self, transform: paste::Transform) {
        let text = self.clipboard().and_then(|c| c.get_text().ok());
        match transformed_clipboard(transform, text) {
            Ok(result) => self.insert_pending(result, transform.label().to_string()),
            Err(message) => {
                self.blocked_link = Some(BlockedLink {
                    reason: tr("تعذّر تحويل اللصق", "Paste transform failed").into(),
                    shown: message,
                    confirm: None,
                    is_app_error: true,
                });
            }
        }
    }

    /// The SFTP host picker: the same hosts the SSH menu lists, but a
    /// selection browses files instead of opening a tab.
    fn open_sftp_hosts(&mut self) {
        let hosts = ssh::host_list(&self.config.ssh_hosts, &ssh::read_user_config());
        if hosts.is_empty() {
            let title = tr("لا مضيفين محفوظين", "No saved hosts");
            self.report_error(
                title,
                tr(
                    "أضف مضيفًا من قائمة SSH أولًا",
                    "Add a host in the SSH menu first",
                ),
            );
            return;
        }
        let rows = ssh_host_rows(hosts)
            .into_iter()
            .map(|(row, label)| match row {
                PaletteRow::SshHost(token) => {
                    let label = format!("SFTP — {token}");
                    (PaletteRow::SftpHost(token), label)
                }
                other => (other, label),
            })
            .collect();
        self.open_palette_rows(PaletteMode::SftpHosts, String::new(), rows);
    }

    /// Start browsing one host. The identity is the SSH menu's choice;
    /// What ssh cannot answer from a key or the agent, the card asks for.
    fn start_sftp_browser(&mut self, token: &str) {
        if ssh::target_from_token(token).is_err() {
            self.report_error(tr("اسم المضيف مرفوض", "That host name was rejected"), "");
            return;
        }
        if let Some(path) = ssh::missing_identity(&self.ssh_identity, |p| p.is_file()) {
            self.report_error(
                tr("ملف الهوية غير موجود", "The identity file is missing"),
                &link::preview(&path.display().to_string(), 240),
            );
            return;
        }
        self.close_sftp();
        self.sftp = Some(SftpBrowser {
            token: token.to_string(),
            identity: self.ssh_identity.clone(),
            cwd: String::new(),
            entries: Vec::new(),
            names: Vec::new(),
            busy: false,
            answers: askpass::Kept::default(),
            listing: None,
        });
        self.sftp_list(None);
    }

    /// The browser's rows: navigation first, then directories, then files.
    /// While a batch runs there is one status line and nothing to select.
    fn sftp_rows(&self) -> Vec<(PaletteRow, String)> {
        let Some(b) = &self.sftp else {
            return Vec::new();
        };
        if b.busy {
            return vec![(
                PaletteRow::SftpStatus(tr("…جارٍ التنفيذ", "…working").to_string()),
                format!("SFTP — {} {}", b.token, tr("…جارٍ التنفيذ", "…working")),
            )];
        }
        let mut rows = vec![
            (PaletteRow::SftpUp, tr(".. (الأعلى)", ".. (up)").to_string()),
            (PaletteRow::SftpRefresh, tr("تحديث", "Refresh").to_string()),
        ];
        // not into a folder whose names are not known yet
        if !b.cwd.is_empty() {
            rows.push((
                PaletteRow::SftpUpload,
                tr("رفع ملف…", "Upload file…").to_string(),
            ));
        }
        for e in &b.entries {
            if e.dir {
                rows.push((
                    PaletteRow::SftpDir(e.name.clone()),
                    format!("📁 {}", sftp::shown_name(&e.name)),
                ));
            } else {
                rows.push((
                    PaletteRow::SftpFile(e.name.clone()),
                    format!("{} — {} B", sftp::shown_name(&e.name), e.size),
                ));
            }
        }
        rows
    }

    /// Show the browser as it is now: over nothing, or in place of its own
    /// earlier rows. Not when the user moved on to another palette or ended
    /// the browser while a batch ran.
    fn reopen_sftp_palette(&mut self) {
        let other = self
            .palette
            .as_ref()
            .is_some_and(|p| p.mode != PaletteMode::Sftp);
        if other || self.sftp.is_none() {
            return;
        }
        let rows = self.sftp_rows();
        self.open_palette_rows(PaletteMode::Sftp, String::new(), rows);
    }

    /// Close the browser and a listing under way, which could still ask for a
    /// password. A transfer goes on.
    fn close_sftp(&mut self) {
        self.sftp_gen += 1;
        if let Some(run) = self.sftp.take().and_then(|b| b.listing) {
            self.asks.refuse_run(run, Instant::now());
            self.stop_connection(run);
        }
    }

    /// A browser that is no longer on screen cannot come back, so it goes, and
    /// the password it kept with it. A batch still running brings it up again.
    fn end_sftp_out_of_sight(&mut self) {
        let shown = self.palette.as_ref().is_some_and(|p| {
            matches!(
                p.mode,
                PaletteMode::Sftp | PaletteMode::SftpUpload | PaletteMode::SftpHosts
            )
        });
        if !shown && self.sftp.as_ref().is_some_and(|b| !b.busy) {
            self.sftp = None;
        }
    }

    /// Where a download lands: the focused pane's folder, else the launch
    /// folder, else the profile root. Never a server-chosen path.
    fn sftp_local_dir(&self) -> Option<std::path::PathBuf> {
        self.session()
            .and_then(|s| s.spawn_cwd())
            .or_else(|| self.start_dir.clone())
            .or_else(|| std::env::var("USERPROFILE").ok())
            .map(std::path::PathBuf::from)
    }

    fn sftp_download(&mut self, name: &str) {
        let Some(dir) = self.sftp_local_dir() else {
            self.report_error(
                tr("لا مجلد محلي معروف", "No local folder known"),
                tr(
                    "افتح مجلدًا في اللوحة أولًا",
                    "Open a folder in the pane first",
                ),
            );
            return;
        };
        // A server's name for the file, and never over a file of the user's.
        let to = sftp::safe_local_name(name).map(|name| {
            dir.join(sftp::free_name(&name, |n| {
                let to = dir.join(n);
                to.exists() || sftp::partial_path(&to).exists()
            }))
        });
        let batch = to
            .as_ref()
            .and_then(|to| sftp::get_batch(&self.sftp_cwd(), name, &sftp::partial_path(to)));
        let (Some(to), Some(batch)) = (to, batch) else {
            self.report_error(
                tr("اسم الملف مرفوض", "That file name was rejected"),
                &link::preview(name, 240),
            );
            return;
        };
        let name = name.to_string();
        self.sftp_run(sftp::Op::Get { name, to }, batch);
    }

    /// The remote folder on screen; empty before the first listing.
    fn sftp_cwd(&self) -> String {
        self.sftp
            .as_ref()
            .map(|b| b.cwd.clone())
            .unwrap_or_default()
    }

    /// List the folder on screen, or the one a `step` away from it.
    fn sftp_list(&mut self, step: Option<&str>) {
        if let Some(batch) = sftp::list_batch(&self.sftp_cwd(), step) {
            self.sftp_run(sftp::Op::List, batch);
        }
    }

    fn sftp_upload(&mut self, raw: &str) {
        if self.sftp_cwd().is_empty() {
            self.reopen_sftp_palette();
            return;
        }
        let path = std::path::PathBuf::from(raw.trim());
        if !path.is_file() {
            self.report_error(
                tr("الملف غير موجود", "That file does not exist"),
                &link::preview(raw, 240),
            );
            self.reopen_sftp_palette();
            return;
        }
        let name = path.file_name().and_then(|n| n.to_str()).map(|name| {
            sftp::free_name(name, |n| {
                self.sftp
                    .as_ref()
                    .is_some_and(|b| sftp::is_taken(&b.names, n))
            })
        });
        let batch = name
            .as_ref()
            .and_then(|name| sftp::put_batch(&self.sftp_cwd(), &path, name));
        let (Some(name), Some(batch)) = (name, batch) else {
            self.report_error(
                tr("اسم الملف مرفوض", "That file name was rejected"),
                &link::preview(raw, 240),
            );
            self.reopen_sftp_palette();
            return;
        };
        // taken from here on, even if the listing after it fails
        if let Some(b) = self.sftp.as_mut() {
            b.names.push(name.clone());
        }
        self.sftp_run(sftp::Op::Put(name), batch);
    }

    /// One bounded background batch. The UI thread never waits on the
    /// network; the reply arrives as a UserEvent with this generation.
    fn sftp_run(&mut self, op: sftp::Op, batch: String) {
        let Some(browser) = self.sftp.as_ref() else {
            return;
        };
        if browser.busy {
            return;
        }
        let token = browser.token.clone();
        let identity = browser.identity.clone();
        let Some(exe) = sftp::resolve_sftp(win32::system32_dir().as_deref(), |p| p.is_file())
        else {
            self.report_error(
                tr(
                    "تعذر العثور على عميل SFTP",
                    "Could not find the SFTP client",
                ),
                tr(
                    "العميل يأتي من مجلد النظام",
                    "The client comes from the system directory",
                ),
            );
            return;
        };
        let mut cmd = std::process::Command::new(&exe);
        let answers = std::sync::Arc::clone(&browser.answers);
        let ask = self.ask_run(&mut cmd, &token, Some(&answers));
        let args = match sftp::build_sftp_args(&token, identity.path(), ask.is_some()) {
            Ok(args) => args,
            Err(_) => {
                self.report_error(tr("اسم المضيف مرفوض", "That host name was rejected"), "");
                return;
            }
        };
        self.sftp_gen += 1;
        let gen = self.sftp_gen;
        if let Some(b) = self.sftp.as_mut() {
            b.busy = true;
            let listing = ask.as_ref().filter(|_| op == sftp::Op::List);
            b.listing = listing.map(|a| a.id);
        }
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("bayan-sftp".into())
            .spawn(move || {
                cmd.args(&args);
                let limit = op.limit();
                let run = ask.as_ref().map_or(0, |a| a.id);
                let paused = || {
                    ask.as_ref()
                        .map_or(Some(std::time::Duration::ZERO), |a| a.waited.total())
                };
                let done = process::run_with_stdin(cmd, batch.into_bytes(), limit, &paused);
                let mut reply = match done {
                    Some(out) => SftpReply {
                        gen,
                        run,
                        logged_in: !matches!(out.status.code(), Some(255 | -1)),
                        op,
                        ok: out.status.success(),
                        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                    },
                    None => SftpReply {
                        gen,
                        run,
                        logged_in: true,
                        op,
                        ok: false,
                        stdout: String::new(),
                        stderr: tr("انتهت المهلة (30 ثانية)", "Timed out (30 s)").to_string(),
                    },
                };
                if let sftp::Op::Get { to, .. } = &mut reply.op {
                    let partial = sftp::partial_path(to);
                    if !reply.ok {
                        let _ = std::fs::remove_file(&partial);
                    } else {
                        match sftp::finish_download(&partial, to) {
                            Ok(landed) => *to = landed,
                            Err(error) => {
                                reply.ok = false;
                                reply.stderr = error.to_string();
                            }
                        }
                    }
                }
                let _ = proxy.send_event(UserEvent::Sftp(reply));
            });
        if spawned.is_err() {
            if let Some(b) = self.sftp.as_mut() {
                b.busy = false;
            }
            self.report_error(
                tr("تعذر بدء عملية SFTP", "Could not start the SFTP run"),
                "",
            );
        }
        self.reopen_sftp_palette();
    }

    /// A batch finished: update the listing, toast a transfer, or raise
    /// the failure. A stale generation (browser ended, newer run began)
    /// leaves the browser alone, but the end of a transfer is still told:
    /// Esc puts the browser away, not the copy.
    fn sftp_reply(&mut self, mut reply: SftpReply) {
        if reply.op == sftp::Op::List && sftp::listing_refused(&reply.stdout, &reply.stderr) {
            reply.ok = false;
        }
        let title = tr("بيان — SFTP", "Bayan — SFTP");
        let refused = self.end_ask(reply.run, reply.logged_in) && !reply.ok;
        match &reply.op {
            sftp::Op::Get { name, to } if reply.ok => self.toast_from_pty(
                title,
                &format!("{}: {name} → {}", tr("نُزل", "Downloaded"), to.display()),
            ),
            sftp::Op::Put(name) if reply.ok => {
                self.toast_from_pty(title, &format!("{}: {name}", tr("رُفع", "Uploaded")))
            }
            _ => {}
        }
        if reply.gen != self.sftp_gen || self.sftp.is_none() {
            if !reply.ok && !refused && reply.op != sftp::Op::List {
                let why = sftp::reason(&reply.stderr, &reply.stdout)
                    .unwrap_or(tr("فشل الاتصال", "The connection failed"));
                let text = format!("{}: {}", tr("تعذّر SFTP", "SFTP failed"), why);
                self.toast_from_pty(title, &link::preview(&text, 200));
            }
            return;
        }
        if let Some(b) = self.sftp.as_mut() {
            b.busy = false;
            b.listing = None;
            // what a failed upload left is its own, for the next try to replace
            if let (sftp::Op::Put(name), false) = (&reply.op, reply.ok) {
                b.names.retain(|n| n != name);
            }
        }
        if refused {
            // Esc on the card: back to the listing, or out if there is none
            if self.sftp_cwd().is_empty() {
                self.sftp = None;
                self.palette = self.palette.take().filter(|p| p.mode != PaletteMode::Sftp);
            } else {
                self.reopen_sftp_palette();
            }
            return;
        }
        if !reply.ok {
            let shown = sftp::reason(&reply.stderr, &reply.stdout)
                .unwrap_or(tr("فشل الاتصال", "The connection failed"));
            self.report_error(tr("تعذّر SFTP", "SFTP failed"), shown);
            self.reopen_sftp_palette();
            return;
        }
        match reply.op {
            sftp::Op::List => {
                let cwd = sftp::parse_pwd(&reply.stdout);
                let listing = sftp::parse_listing(&reply.stdout);
                if let Some(b) = self.sftp.as_mut() {
                    // a list without its folder's name is of no known folder
                    b.cwd = cwd.unwrap_or_default();
                    b.entries = listing.entries;
                    b.names = listing.names;
                }
                self.reopen_sftp_palette();
            }
            sftp::Op::Get { .. } => self.reopen_sftp_palette(),
            // show the uploaded file in the listing
            sftp::Op::Put(_) => self.sftp_list(None),
        }
    }

    /// One control-API request: parse, apply, serialize. Every failure is
    /// an error response, never a partial action followed by silence.
    fn ctl_handle(&mut self, line: &str, el: &ActiveEventLoop) -> String {
        let request = match ctl::parse_request(line) {
            Ok(request) => request,
            Err(message) => return ctl::error_response(&message),
        };
        match self.ctl_apply(request, el) {
            Ok(mut value) => {
                value["ok"] = serde_json::json!(true);
                value.to_string()
            }
            Err(message) => ctl::error_response(&message),
        }
    }

    fn ctl_apply(
        &mut self,
        request: ctl::Request,
        el: &ActiveEventLoop,
    ) -> Result<serde_json::Value, String> {
        use serde_json::json;
        match request {
            ctl::Request::List => Ok(self.ctl_list()),
            ctl::Request::Focus { tab, pane } => {
                self.ctl_target(tab, pane)?;
                self.switch_tab(tab);
                if let Some(pi) = pane {
                    self.focus_pane_at(pi);
                }
                self.sync_focus(None);
                Ok(json!({}))
            }
            ctl::Request::NewTab { cwd } => {
                // the same folder gate a launch gets: no arbitrary path
                let dir = match cwd {
                    Some(raw) => Some(cli::gate_start_dir(&raw)?),
                    None => None,
                };
                let before = self.tabs.len();
                self.spawn_tab(dir);
                if self.tabs.len() == before {
                    return Err("the tab did not start".into());
                }
                // not always the last one: `new_tab_position`
                Ok(json!({"tab": self.active}))
            }
            ctl::Request::ClosePane { tab, pane } => {
                self.ctl_target(tab, Some(pane))?;
                self.remove_pane(tab, pane, el);
                Ok(json!({}))
            }
            ctl::Request::Split {
                tab,
                pane,
                vertical,
            } => {
                self.ctl_target(tab, Some(pane))?;
                self.switch_tab(tab);
                self.focus_pane_at(pane);
                let before = self.tabs[tab].panes.len();
                self.perform_action(
                    if vertical {
                        keybinds::Action::SplitV
                    } else {
                        keybinds::Action::SplitH
                    },
                    el,
                );
                if self.tabs.get(tab).is_none_or(|t| t.panes.len() == before) {
                    return Err("the pane did not split".into());
                }
                Ok(json!({}))
            }
            ctl::Request::Send { tab, pane, text } => {
                self.ctl_target(tab, Some(pane))?;
                if self.pending_paste.is_some() {
                    // the card may hold text the user is still editing
                    return Err("a confirmation is open in the window".into());
                }
                self.switch_tab(tab);
                self.focus_pane_at(pane);
                self.sync_focus(None);
                // the ordinary paste guard: risky text waits on the card,
                // and the response says so instead of pretending it ran.
                // The request names one pane, so `Drop`: never the panes a
                // broadcast types into.
                self.arm_pending_drop(text, None);
                Ok(json!({"pending": self.pending_paste.is_some()}))
            }
            ctl::Request::Batch { hosts, command } => {
                let dir = win32::system32_dir();
                let mut opened = 0usize;
                let mut failed: Vec<String> = Vec::new();
                for token in &hosts {
                    match ssh::prepare_launch(
                        dir.as_deref(),
                        |p| p.is_file(),
                        token,
                        self.ssh_identity.path(),
                    ) {
                        Ok(launch) => {
                            // the remote command is one argv element after
                            // the destination — never typed into a local shell
                            let mut args = launch.args.clone();
                            args.push(command.clone());
                            let line = ssh::command_line(&launch.program, &args);
                            let mut argv = vec![launch.program.to_string_lossy().into_owned()];
                            argv.extend(args);
                            let before = self.tabs.len();
                            self.spawn_tab_named(
                                None,
                                &line,
                                Some(&argv),
                                Some(launch.title.clone()),
                            );
                            if self.tabs.len() > before {
                                opened += 1;
                            } else {
                                failed.push(token.clone());
                            }
                        }
                        Err(_) => failed.push(token.clone()),
                    }
                }
                Ok(json!({"opened": opened, "failed": failed}))
            }
        }
    }

    /// Index validation before any state changes: an out-of-range target
    /// is an error, not a clamp onto a different pane.
    fn ctl_target(&self, tab: usize, pane: Option<usize>) -> Result<(), String> {
        let t = self.tabs.get(tab).ok_or("tab index out of range")?;
        if let Some(pi) = pane {
            if pi >= t.panes.len() {
                return Err("pane index out of range".into());
            }
        }
        Ok(())
    }

    /// The session snapshot `list` returns: tabs, panes, focus, commands.
    fn ctl_list(&self) -> serde_json::Value {
        use serde_json::json;
        let tabs: Vec<serde_json::Value> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(ti, t)| {
                json!({
                    "index": ti,
                    "title": t.label(),
                    "focused": ti == self.active,
                    "panes": t.panes.iter().enumerate().map(|(pi, p)| json!({
                        "index": pi,
                        "id": p.id,
                        "focused": pi == t.focused,
                        "command": p.command,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!({ "tabs": tabs })
    }

    /// Open the control pipe when `control_api` asks for it. It is opt-in and
    /// never served by an elevated window: the pipe would let a medium-IL
    /// client drive a high-IL shell. Once open it stays; `UserEvent::Ctl`
    /// refuses while the setting is off.
    fn serve_ctl(&mut self) {
        if !self.config.control_api_on() || self.elevated || self.ctl_served {
            return;
        }
        match ctl::serve(self.proxy.clone()) {
            Ok(()) => self.ctl_served = true,
            Err(error) if cfg!(windows) => {
                self.config_notice = Some(ConfigNotice {
                    text: format!("{}: {error}", tr("واجهة التحكم", "Control API")),
                    until: Some(Instant::now() + std::time::Duration::from_secs(8)),
                });
            }
            Err(_) => {}
        }
    }

    fn forward_running(&self, spec: &forwards::Spec) -> bool {
        self.forwards.iter().any(|r| &r.spec == spec)
    }

    /// Start one forward as a contained `ssh -N` child. A watcher thread
    /// polls its exit (the child is shared behind a mutex so a manual stop
    /// can kill it without racing the watcher) and reports an unexpected
    /// end as a UserEvent.
    fn start_forward(&mut self, spec: &forwards::Spec) {
        if self.forward_running(spec) {
            return;
        }
        if forwards::validate(spec).is_err() {
            self.report_error(
                tr("مواصفات التحويل مرفوضة", "That forward was rejected"),
                &forwards::label(spec),
            );
            return;
        }
        let Some(exe) = ssh::resolve_openssh(win32::system32_dir().as_deref(), |p| p.is_file())
        else {
            self.report_error(
                tr(
                    "تعذر العثور على عميل الاتصال",
                    "Could not find the OpenSSH client",
                ),
                tr(
                    "العميل يأتي من مجلد النظام",
                    "The client comes from the system directory",
                ),
            );
            return;
        };
        let mut cmd = std::process::Command::new(&exe);
        let ask = self.ask_run(&mut cmd, &spec.host, None);
        let args = match forwards::forward_args(spec, self.ssh_identity.path(), ask.is_some()) {
            Ok(args) => args,
            Err(_) => {
                self.report_error(
                    tr("مواصفات التحويل مرفوضة", "That forward was rejected"),
                    &forwards::label(spec),
                );
                return;
            }
        };
        cmd.args(&args);
        let Some((mut child, job)) = process::spawn_contained(cmd) else {
            self.report_error(
                tr("تعذر بدء التحويل", "Could not start the forward"),
                &forwards::label(spec),
            );
            return;
        };
        // What ssh says goes to the toast that tells of its end.
        let said = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let said = std::sync::Arc::clone(&said);
            let _ = std::thread::Builder::new()
                .name("bayan-forward-err".into())
                .spawn(move || {
                    use std::io::Read;
                    let mut buf = [0u8; 1024];
                    while let Ok(n @ 1..) = stderr.read(&mut buf) {
                        let Ok(mut said) = said.lock() else { return };
                        said.extend_from_slice(&buf[..n]);
                        let old = said.len().saturating_sub(4096);
                        said.drain(..old);
                    }
                });
        }
        let child = std::sync::Arc::new(std::sync::Mutex::new(child));
        let watcher = std::sync::Arc::clone(&child);
        let proxy = self.proxy.clone();
        // the child, not its spec: the same forward can have been stopped and
        // started again before this is read
        let gone = std::sync::Arc::downgrade(&child);
        let spawned = std::thread::Builder::new()
            .name("bayan-forward".into())
            .spawn(move || loop {
                let status = watcher
                    .lock()
                    .ok()
                    .and_then(|mut c| c.try_wait().ok().flatten());
                if status.is_some() {
                    // its last words may still be in the pipe
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    let said = said
                        .lock()
                        .map(|s| String::from_utf8_lossy(&s).into_owned())
                        .unwrap_or_default();
                    let _ = proxy.send_event(UserEvent::ForwardExit(gone.clone(), said));
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            });
        if spawned.is_err() {
            if let Ok(mut c) = child.lock() {
                let _ = c.kill();
                let _ = c.wait();
            }
            self.report_error(
                tr("تعذر بدء التحويل", "Could not start the forward"),
                &forwards::label(spec),
            );
            return;
        }
        self.forwards.push(ForwardRun {
            spec: spec.clone(),
            child,
            _job: job,
            ask,
        });
        self.request_redraw();
    }

    /// Let `cmd`, a connection to `host`, ask the user through the card.
    /// `None` leaves it with keys and the agent.
    fn ask_run(
        &mut self,
        cmd: &mut std::process::Command,
        host: &str,
        kept: Option<&askpass::Kept>,
    ) -> Option<askpass::Run> {
        if self.ask_server.is_none() {
            let proxy = self.proxy.clone();
            self.ask_server = askpass::Server::start(move |question| {
                // a window that is gone drops the question, which is "no"
                let _ = proxy.send_event(UserEvent::Ask(question));
            })
            .ok();
        }
        let run = self.ask_server.as_mut()?.run()?;
        run.arm(cmd).ok()?;
        self.asks.begin(run.id, host, kept);
        Some(run)
    }

    /// The question card is on screen: it waits behind every other card.
    pub(crate) fn ask_visible(&self) -> bool {
        self.asks.card().is_some()
            && self.pending_close.is_none()
            && self.pending_paste.is_none()
            && self.blocked_link.is_none()
    }

    /// The card that is up has been drawn, and long enough ago to be read. A
    /// card drawn before it does not count for ssh's question.
    pub(crate) fn card_read(&self, now: Instant) -> bool {
        let ask = self.ask_visible();
        let shown = self.card_shown;
        let same = |s: &input::CardShown| (s.kind == input::CardKind::Ask) == ask;
        input::card_click_counts(shown.filter(same), now)
    }

    /// Enter or Esc on that card, from the keyboard or from its buttons.
    pub(crate) fn answer_ask(&mut self, yes: bool) {
        let now = Instant::now();
        if yes {
            self.asks.accept(now);
        } else if let Some(run) = self.asks.refuse(now) {
            self.stop_connection(run);
        }
        self.card_shown = None;
        self.request_redraw();
    }

    /// End a connection the user said no to. ssh would go on, and send the
    /// server an empty password for every "no".
    fn stop_connection(&mut self, run: u64) {
        if let Some(server) = &self.ask_server {
            server.stop(run); // an SFTP batch looks at this
        }
        for forward in &self.forwards {
            if forward.ask.as_ref().is_some_and(|a| a.id == run) {
                if let Ok(mut child) = forward.child.lock() {
                    let _ = child.kill();
                }
            }
        }
    }

    /// A connection ended, and its card with it. True when the user had said
    /// no to it.
    fn end_ask(&mut self, run: u64, logged_in: bool) -> bool {
        if self.asks.card().is_some_and(|c| c.run == run) {
            self.card_shown = None; // the next card has not been read yet
        }
        self.request_redraw();
        self.asks.end(run, logged_in, Instant::now())
    }

    /// A password is not composed: an input method shows what is typed.
    fn keep_ime_from(&mut self, ask_card: bool) {
        if self.ime_off != ask_card {
            self.ime_off = ask_card;
            if let Some(w) = &self.window {
                w.set_ime_allowed(!ask_card);
            }
            if let Some(r) = self.renderer.as_mut() {
                r.preedit = None;
            }
            self.ime_area_reset = true;
        }
    }

    fn stop_forward(&mut self, spec: &forwards::Spec) {
        if let Some(pos) = self.forwards.iter().position(|r| &r.spec == spec) {
            let run = self.forwards.remove(pos);
            let ask = run.ask.as_ref().map_or(0, |a| a.id);
            if let Ok(mut child) = run.child.lock() {
                let _ = child.kill();
                let _ = child.wait();
            }
            // the job closes and the tree dies, before its question does: ssh
            // would answer "no" with an empty password
            drop(run);
            self.end_ask(ask, false);
            self.request_redraw();
        }
    }

    /// The forward manager: one toggle row per valid spec, then the way to
    /// the config file that defines them. Structured lists live in
    /// config.json, the same as snippets and triggers.
    fn open_forwards_menu(&mut self) {
        let mut rows: Vec<(PaletteRow, String)> = Vec::new();
        for (i, spec) in self.config.ssh_forwards.iter().enumerate() {
            if forwards::validate(spec).is_err() {
                continue;
            }
            let glyph = if self.forward_running(spec) {
                "⏹"
            } else {
                "▶"
            };
            rows.push((
                PaletteRow::ForwardToggle(i),
                format!("{glyph} {}", forwards::label(spec)),
            ));
        }
        rows.push((
            PaletteRow::OpenSshHostsConfig,
            tr(
                "تحرير التحويلات في ملف الإعداد",
                "Edit forwards in config.json",
            )
            .to_string(),
        ));
        self.open_palette_rows(PaletteMode::Forwards, String::new(), rows);
    }

    fn open_ssh_menu(&mut self) {
        let hosts = ssh::host_list(&self.config.ssh_hosts, &ssh::read_user_config());
        if hosts.is_empty() {
            // Not a card: the list is empty, but the palette still opens with
            // a way to add a host and both files that can hold one. The user
            // is never sent away to edit a path by hand.
            let mut rows = ssh_empty_rows();
            rows.push((
                PaletteRow::OpenSshIdentity,
                ssh_identity_label(&self.ssh_identity),
            ));
            rows.push((PaletteRow::OpenSftp, sftp_label_open().to_string()));
            rows.push((PaletteRow::OpenForwards, forwards_label_open().to_string()));
            self.open_palette_rows(PaletteMode::SshHosts, String::new(), rows);
            return;
        }
        let mut rows = ssh_host_rows(hosts);
        rows.push((
            PaletteRow::OpenSshIdentity,
            ssh_identity_label(&self.ssh_identity),
        ));
        rows.push((PaletteRow::OpenSftp, sftp_label_open().to_string()));
        rows.push((PaletteRow::OpenForwards, forwards_label_open().to_string()));
        self.open_palette_rows(PaletteMode::SshHosts, String::new(), rows);
    }

    /// The add-host input. Typing filters to one connect row; Enter saves the
    /// host into config.json and opens it in a tab.
    fn open_add_ssh_host(&mut self) {
        self.open_palette_rows(PaletteMode::AddSshHost, String::new(), Vec::new());
    }

    /// Save a host from the palette, then connect. The in-memory config takes
    /// it even if the write fails (an elevated window), so the connection the
    /// user just asked for still happens.
    fn add_ssh_host(&mut self, token: &str) {
        if !self.config.ssh_hosts.iter().any(|host| host == token) {
            // onto each list by itself: config.lua may have replaced the one
            // in use, and the file keeps its own
            self.remember(token.to_string(), |config, value| {
                if !config.ssh_hosts.contains(&value) {
                    config.ssh_hosts.push(value);
                }
            });
            self.save_config();
        }
        self.open_ssh_host(token);
    }

    /// Create `~/.ssh/config` when it is missing, then open it in the editor.
    /// The created file is comments only: a click does not invent a Host the
    /// user did not type.
    fn open_ssh_config_file(&mut self) {
        let Some(path) = ssh::ssh_dir().map(|dir| dir.join("config")) else {
            self.report_error(
                tr("تعذر إيجاد مجلد المستخدم", "Could not find the home folder"),
                "",
            );
            return;
        };
        if let Err(error) = ssh::ensure_config_at(&path) {
            self.report_error(
                tr(
                    "تعذر إنشاء ملف إعداد SSH",
                    "Could not create the SSH config file",
                ),
                &error.to_string(),
            );
            return;
        }
        self.edit_local_file(&path);
    }

    /// Open Bayan's config.json, where `ssh_hosts` also lives. A missing file
    /// is created from the live document first, so the editor has something
    /// to open.
    fn open_bayan_config_file(&mut self) {
        let path = config::config_path();
        if !path.exists() {
            self.save_config();
            if !path.exists() {
                return; // save_config already said why it could not write
            }
        }
        self.edit_local_file(&path);
    }

    /// "Open the session file" in the palette. A missing session.json is first
    /// written from the live tabs, so the row always opens something
    /// useful; an elevated window still cannot create that file.
    fn open_session_file(&mut self) {
        let Some(path) = state_path() else {
            self.report_error(
                tr("تعذر تحديد ملف الجلسة", "Could not locate the session file"),
                "USERPROFILE",
            );
            return;
        };
        if !path.exists() {
            self.save_state();
        }
        if path.exists() {
            self.edit_local_file(&path);
        } else {
            self.report_error(
                tr("تعذر فتح ملف الجلسة", "Could not open the session file"),
                &path.display().to_string(),
            );
        }
    }

    /// A file Bayan itself chose: the configured editor when there is one,
    /// else the same settle path a clicked `path:line` link takes. The
    /// resulting refusal (a bad path, no editor) still lands on a card.
    fn edit_local_file(&mut self, path: &std::path::Path) {
        let shown = path.display().to_string();
        let editor = elevate::configured_editor(self.elevated, self.config.editor.as_deref());
        match link::edit_local(&shown, 1, editor) {
            link::Action::Refuse { reason, shown } => self.refuse_link(reason, &shown),
            action => self.spawn_link_open(action),
        }
    }

    /// The identity picker: the default (agent / config) plus every private
    /// key whose `.pub` sibling exists in `~/.ssh`. Choosing a row only records
    /// the path; `open_ssh_host` passes it as `-i` to the next connection.
    fn open_ssh_identity_menu(&mut self) {
        let items = ssh::ssh_dir()
            .map(|dir| ssh::identity_files(&dir))
            .unwrap_or_default();
        let rows = identity_menu_rows(items, &self.ssh_identity);
        self.open_palette_rows(PaletteMode::SshIdentity, String::new(), rows);
    }

    fn open_ssh_host(&mut self, token: &str) {
        if let Some(path) = ssh::missing_identity(&self.ssh_identity, |p| p.is_file()) {
            let title = tr("ملف الهوية غير موجود", "The identity file is missing");
            self.report_error(title, &path.display().to_string());
            return;
        }
        let dir = win32::system32_dir();
        let launch = match ssh::prepare_launch(
            dir.as_deref(),
            |p| p.is_file(),
            token,
            self.ssh_identity.path(),
        ) {
            Ok(launch) => launch,
            Err(ssh::SshError::NoClient) => {
                let title = tr(
                    "تعذر العثور على عميل الاتصال",
                    "Could not find the OpenSSH client",
                );
                self.report_error(
                    title,
                    tr(
                        "العميل يأتي من مجلد النظام",
                        "The client comes from the system directory",
                    ),
                );
                return;
            }
            Err(ssh::SshError::BadHost) => {
                let title = tr("اسم المضيف مرفوض", "That host name was rejected");
                self.report_error(title, "");
                return;
            }
            Err(ssh::SshError::BadIdentity) => {
                let title = tr("مسار الهوية مرفوض", "That identity path was rejected");
                self.report_error(title, "");
                return;
            }
        };
        let cwd = self.session().and_then(|s| s.spawn_cwd());
        if self.config.mux_enabled() && self.spawn_mux_command(cwd.clone(), &launch) {
            return;
        }
        let before = self.tabs.len();
        // The resolved argv is the process: System32's ssh.exe and its
        // arguments, with no shell wrapper and no second split.
        let argv: Vec<String> = std::iter::once(launch.program.to_string_lossy().into_owned())
            .chain(launch.args.iter().cloned())
            .collect();
        self.spawn_tab_named(cwd, &launch.command_line, Some(&argv), Some(launch.title));
        if self.tabs.len() == before && self.blocked_link.is_none() {
            let title = tr("تعذر تشغيل الاتصال", "Could not start the connection");
            self.report_error(title, &launch.command_line);
        }
    }

    /// Start `launch` inside the mux server and attach a tab to it.
    /// False means the server was not used; the caller starts a local tab.
    fn spawn_mux_command(&mut self, cwd: Option<String>, launch: &ssh::SshLaunch) -> bool {
        if !self.ensure_mux() {
            return false;
        }
        let Some(client) = self.mux_client.clone() else {
            return false;
        };
        let spec = mux::SpawnSpec {
            title: launch.title.clone(),
            cwd: cwd.clone().unwrap_or_default(),
            program: launch.program.display().to_string(),
            args: launch.args.clone(),
            cols: self.size.cols.max(1) as u16,
            rows: self.size.rows.max(1) as u16,
        };
        let attached = match client.spawn(spec) {
            Ok(attached) => attached,
            Err(error) => {
                eprintln!("bayan: mux spawn failed: {error}");
                return false;
            }
        };
        let title = launch.title.clone();
        let command = launch.command_line.clone();
        let Some(pane) = self.pane_from_attached(attached, &command) else {
            return false;
        };
        self.adopt_tab(cwd, pane, Some(title));
        true
    }

    /// A session over streams that are not a console of ours.
    fn session_from_io(
        &self,
        id: u64,
        command: &str,
        io: term::SessionIo,
    ) -> Result<Session, Box<dyn std::error::Error>> {
        Session::from_parts(term::SessionArgs {
            size: self.size,
            proxy: self.proxy.clone(),
            id,
            scrollback: self.config.scrollback_lines(),
            shell: command.to_string(),
            kitty_protocol: self.config.kitty_protocol_on(),
            prompt_nonce: term::NONCE_OFF.to_string(),
            images: Arc::clone(&self.image_budget),
            // the scripts, if any, belong to a mux server's process
            integration: shellint::IntegrationDir(None),
            io,
        })
    }

    fn pane_from_attached(&mut self, attached: mux::Attached, command: &str) -> Option<Pane> {
        let id = self.next_id;
        self.next_id += 1;
        let remote = attached.id;
        let armed = std::sync::Arc::clone(&attached.armed);
        let io = term::SessionIo {
            reader: attached.reader,
            writer: attached.writer,
            master: None,
            child: None,
            on_resize: Some(attached.on_resize),
            on_kill: Some(attached.on_kill),
        };
        let session = self
            .session_from_io(id, command, io)
            .map_err(|error| {
                eprintln!("bayan: mux pane failed: {error}");
                error
            })
            .ok()?;
        session.skip_output();
        Some(Pane {
            id,
            session,
            frame: pane_frame::PaneFrame::new(),
            visual_selection: None,
            command: command.to_string(),
            profile: None,
            last_output: None,
            progress: None,
            status: None,
            issues: Vec::new(),
            pass_lock: false,
            awake: awake::Wish::Nothing,
            ended: None,
            born: Instant::now(),
            mux: Some(MuxBind { id: remote, armed }),
        })
    }

    fn focused_is_mux(&self) -> bool {
        self.tabs
            .get(self.active)
            .and_then(|t| t.panes.get(t.focused))
            .is_some_and(|p| p.mux.is_some())
    }

    fn detach_focused(&mut self, el: &ActiveEventLoop) {
        if !self.ensure_mux() {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(pane) = tab.panes.get_mut(tab.focused) else {
            return;
        };
        let Some(bind) = pane.mux.as_ref() else {
            return;
        };
        bind.armed
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let remote = bind.id;
        let pi = tab.focused;
        if let Some(client) = &self.mux_client {
            let _ = client.detach(remote);
        }
        self.remove_pane(self.active, pi, el);
    }

    fn open_detached_menu(&mut self) {
        if !self.ensure_mux() {
            return;
        }
        let sessions = self
            .mux_client
            .as_ref()
            .and_then(|c| c.list().ok())
            .unwrap_or_default();
        if sessions.is_empty() {
            let title = tr("لا جلسات مفصولة", "No detached sessions");
            self.report_error(title, "");
            return;
        }
        let rows = sessions
            .into_iter()
            .flat_map(|s| {
                let title = if s.title.is_empty() {
                    s.command.clone()
                } else {
                    s.title.clone()
                };
                [
                    (
                        PaletteRow::Reattach(s.id),
                        format!("{} — {title}", mux::label_reattach()),
                    ),
                    (
                        PaletteRow::KillSession(s.id),
                        format!("{} — {title}", mux::label_kill()),
                    ),
                ]
            })
            .collect();
        self.open_palette_rows(PaletteMode::Detached, String::new(), rows);
    }

    fn reattach_session(&mut self, id: u64) {
        if !self.ensure_mux() {
            return;
        }
        let Some(client) = self.mux_client.clone() else {
            return;
        };
        let attached = match client.reattach(id) {
            Ok(attached) => attached,
            Err(error) => {
                eprintln!("bayan: reattach failed: {error}");
                return;
            }
        };
        let title = attached.title.clone();
        let command = attached.command.clone();
        if let Some(pane) = self.pane_from_attached(attached, &command) {
            pane.session.rejoined();
            self.adopt_tab(None, pane, Some(title));
        }
    }

    fn kill_detached(&mut self, id: u64) {
        if let Some(client) = &self.mux_client {
            client.kill_remote(id);
        }
    }

    /// The window's content area: below the tab bar, inside the padding.
    pub(crate) fn content_rect(&self) -> Option<render::Rect> {
        #[cfg(test)]
        if let Some(rect) = self.test_content {
            return Some(rect);
        }
        let (r, w) = (self.renderer.as_ref()?, self.window.as_ref()?);
        let px = w.inner_size();
        // the padding setting insets the whole content area evenly
        let pad = self.padding_physical();
        let (x, y, w, h) = r.sheet_rect(px.width as i32, px.height as i32, self.side_width());
        Some((x + pad, y + pad, (w - pad * 2).max(1), (h - pad * 2).max(1)))
    }

    /// The seams: a line with the same room on each side of it, enough for
    /// the scrollbar and for text to stand clear of the line. No padding
    /// means the user wants every column, so the seam is one pixel.
    pub(crate) fn split_gaps(&self) -> layout::Gaps {
        let room = self.seam_room();
        if room <= 0 {
            return layout::Gaps::HAIRLINE;
        }
        let gap = room * 2 + self.config.pane_border_px() as i32;
        layout::Gaps {
            beside: gap,
            stacked: gap,
        }
    }

    /// The room between a pane and the line beside it.
    fn seam_room(&self) -> i32 {
        let scale = self.window.as_ref().map_or(1.0, |w| w.scale_factor());
        let least = (8.0 * scale).round() as i32;
        self.scrollbar_gutter()
            .max(least.min(self.padding_physical()))
    }

    /// The line of each seam: in its middle, on to the window's edge or to
    /// the line it meets.
    fn divider_lines(&self) -> Vec<render::Rect> {
        let Some(content) = self.content_rect() else {
            return Vec::new();
        };
        let (room, pad) = (self.seam_room(), self.padding_physical());
        let line = |d: layout::Divider| divider_line(&d, content, room, pad);
        self.dividers().into_iter().map(line).collect()
    }

    /// Configured thickness in physical pixels (`width` × the window scale).
    pub(crate) fn scrollbar_width_px(&self) -> i32 {
        let scale = self
            .window
            .as_ref()
            .map(|w| w.scale_factor() as f32)
            .unwrap_or(1.0);
        self.config.scrollbar.width_px_at(scale)
    }

    /// Bar thickness that fits in the padding. Never wider than the padding,
    /// so the outer bar cannot enter the grid.
    pub(crate) fn scrollbar_gutter(&self) -> i32 {
        if self.config.scrollbar.side() == scrollbar::Side::Hidden {
            return 0;
        }
        let pad = self.padding_physical();
        if pad <= 0 {
            return 0;
        }
        let width = self.scrollbar_width_px();
        if width <= 1 {
            return 0;
        }
        width.min(pad)
    }

    fn padding_physical(&self) -> i32 {
        let scale = self
            .window
            .as_ref()
            .map(|w| w.scale_factor() as f32)
            .unwrap_or(1.0);
        self.config.padding_px_at(scale)
    }

    /// Pane rects for the active tab within the window's content area.
    fn pane_rects(&self) -> Vec<render::Rect> {
        let (Some(content), Some(t)) = (self.content_rect(), self.tabs.get(self.active)) else {
            return Vec::new();
        };
        if t.zoomed && t.panes.len() > 1 {
            zoom_rects(content, t.panes.len(), t.focused)
        } else {
            t.layout
                .rects_spaced(content, t.panes.len(), self.split_gaps())
        }
    }

    /// The active tab's dividers (none while zoomed: one pane shows).
    pub(crate) fn dividers(&self) -> Vec<layout::Divider> {
        match (self.content_rect(), self.tabs.get(self.active)) {
            (Some(content), Some(t)) if t.panes.len() > 1 && !t.zoomed => {
                t.layout.dividers_spaced(content, self.split_gaps())
            }
            _ => Vec::new(),
        }
    }

    /// Drag divider `i` (an index into `dividers()`) to the pointer: the two
    /// sides of that one split trade size.
    fn drag_divider_to(&mut self, i: usize, pos: PhysicalPosition<f64>) {
        let Some(d) = self.dividers().get(i).cloned() else {
            return;
        };
        let Some(content) = self.content_rect() else {
            return;
        };
        let gaps = self.split_gaps();
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let p = match d.axis {
            Orientation::Row => pos.x,
            Orientation::Column => pos.y,
        };
        t.layout.drag_spaced(&d, content, p, gaps);
        self.relayout_active();
        self.request_redraw();
    }

    /// Resize every pane of the ACTIVE tab to its rect (background tabs
    /// re-layout when they become active — the standard terminal tradeoff).
    fn relayout_active(&mut self) {
        // Pane rows moved. Cached link spans would underline the wrong cells,
        // and a pixel offset belongs to the old cell height.
        self.link_cache.clear();
        // a list of rows, too
        let rows = |p: &mut Palette| p.mode == PaletteMode::OutputLines;
        self.palette.take_if(rows);
        scroll::apply_resize(&mut self.smooth);
        // A wrap changes what the reader sees even when the cursor does not.
        self.bump_reader();
        // resolve "hide the bar with one tab" BEFORE measuring the content
        let hide = self.config.hide_single_tab_on() && self.tabs.len() <= 1;
        if let Some(r) = self.renderer.as_mut() {
            r.set_bar_hidden(hide);
        }
        let rects = self.pane_rects();
        let Some(r) = self.renderer.as_ref() else {
            return;
        };
        let (cw, ch) = (r.cell_w, r.cell_h);
        // Same cell the grid was measured with. `CSI 14 t` multiplies it
        // by each pane's columns and rows.
        term::set_text_area_cell(cw, ch);
        if let Some(t) = self.tabs.get_mut(self.active) {
            for (pane, rect) in t.panes.iter_mut().zip(&rects) {
                if !rect_visible(rect) {
                    continue; // zoomed away: keep the size it had
                }
                let g = TermSize {
                    // the grid only: the scrollbar lives in the padding or
                    // the seam, so it is not a column
                    cols: scrollbar::grid_columns(rect.2, cw),
                    rows: ((rect.3 as f32 / ch) as usize).max(3),
                };
                pane.session.resize(g);
            }
        }
    }

    /// The active tab's tree after splitting its focused pane, or `None` when
    /// there is no room (`Node::split_to_fit`) or at `MAX_PANES_PER_TAB`.
    fn split_layout(&self, orientation: Orientation) -> Option<layout::Node> {
        let t = self.tabs.get(self.active)?;
        let n = t.panes.len();
        if n >= MAX_PANES_PER_TAB {
            return None;
        }
        // nothing to measure before the first frame
        let (Some(content), Some(r)) = (self.content_rect(), self.renderer.as_ref()) else {
            let mut tree = t.layout.clone();
            tree.split(t.focused, orientation, n);
            return Some(tree);
        };
        let min = (r.cell_w * MIN_SPLIT_CELLS.0, r.cell_h * MIN_SPLIT_CELLS.1);
        t.layout
            .split_to_fit(t.focused, orientation, n, content, self.split_gaps(), min)
    }

    /// Split the active tab (EasyTer: Ctrl+Shift+E side-by-side, O stacked).
    fn split(&mut self, orientation: Orientation) {
        let Some(tree) = self.split_layout(orientation) else {
            self.config_notice = Some(ConfigNotice {
                text: tr("لا يتسع المكان للوح آخر", "No room for another pane here").into(),
                until: Some(Instant::now() + std::time::Duration::from_secs(5)),
            });
            self.request_redraw();
            return;
        };
        let cwd = self.session().and_then(|s| s.spawn_cwd());
        let Some(pane) = self.spawn_pane(cwd.as_deref()) else {
            return;
        };
        if let Some(t) = self.tabs.get_mut(self.active) {
            // the FOCUSED pane splits the way that was asked, and only it:
            // side by side and stacked mix freely in one tab
            t.layout = tree;
            t.panes.push(pane);
            t.focused = t.panes.len() - 1;
            // the new pane has to be seen: a split ends the zoom
            t.zoomed = false;
        }
        self.relayout_active();
        self.sync_focus(None);
        self.request_redraw();
    }

    /// Close a whole tab (the tab-bar ×). Confirms when any pane still runs.
    fn request_close_tab(&mut self, ti: usize, el: &ActiveEventLoop) {
        let Some(t) = self.tabs.get(ti) else {
            return;
        };
        let running = t.panes.iter().any(|p| p.running().is_some());
        if self.config.confirm_close_on() && running {
            self.pending_close = Some(CloseTarget::Tab(ti));
            self.request_redraw();
            return;
        }
        self.remove_tab(ti, el);
    }

    /// The tabs in the group of the tab that holds pane `keep`, without that
    /// tab: all of them, or only those after it.
    fn tabs_beside(&self, keep: u64, after: bool) -> Vec<usize> {
        self.find_pane(keep).map_or_else(Vec::new, |(ti, _)| {
            groups::beside(&self.tab_groups(), ti, after)
        })
    }

    /// Close the tabs beside the active one. Confirms when a command runs in
    /// any of them.
    fn request_close_beside(&mut self, after: bool, el: &ActiveEventLoop) {
        let keep = self.tabs.get(self.active).and_then(|t| t.panes.first());
        let Some(keep) = keep.map(|p| p.id) else {
            return;
        };
        let target = CloseTarget::Beside { keep, after };
        self.pending_close = Some(target);
        if !self.config.confirm_close_on() || self.running_beside(keep, after) == 0 {
            self.resolve_close(keep::Answer::Stop, el);
        }
        self.request_redraw();
    }

    /// How many panes still run a command in those tabs.
    fn running_beside(&self, keep: u64, after: bool) -> usize {
        self.tabs_beside(keep, after)
            .iter()
            .flat_map(|&ti| &self.tabs[ti].panes)
            .filter(|p| p.running().is_some())
            .count()
    }

    /// Kill every pane in a tab and drop the tab; the last tab closes Bayan.
    fn remove_tab(&mut self, ti: usize, el: &ActiveEventLoop) {
        self.drop_tab(ti);
        if self.tabs.is_empty() {
            self.quit(el);
        }
    }

    /// [`Self::remove_tab`] without the end of the program.
    fn drop_tab(&mut self, ti: usize) {
        self.abandon_mouse();
        self.remember_closed(ti);
        let Some(mut t) = (ti < self.tabs.len()).then(|| self.tabs.remove(ti)) else {
            return;
        };
        if matches!(self.pending_close, Some(CloseTarget::Tab(i)) if i == ti)
            || matches!(self.pending_close, Some(CloseTarget::Pane(i, _)) if i == ti)
        {
            self.pending_close = None;
        }
        let removed: Vec<u64> = t.panes.iter().map(|p| p.id).collect();
        dismiss_paste_for(&mut self.pending_paste, &removed);
        for mut pane in t.panes.drain(..) {
            drop_log_notice(&mut self.config_notice, &pane.session);
            pane.session.kill();
        }
        if self.tabs.is_empty() {
            return;
        }
        self.after_tab_removed(ti, t.group);
        self.relayout_active();
        self.sync_focus(None);
        self.request_redraw();
    }

    /// The per-tab resets for whichever tab just came on screen.
    fn enter_tab(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.attention = false; // you're looking at it now
        }
        self.search = None; // the bar belongs to the tab that opened it
    }

    /// Remove one pane; a tab with no panes closes, the last tab closes Bayan.
    fn remove_pane(&mut self, ti: usize, pi: usize, el: &ActiveEventLoop) {
        // before the pane is gone, so a tracked button can still be released
        self.abandon_mouse();
        let Some(t) = self.tabs.get_mut(ti) else {
            return;
        };
        if pi >= t.panes.len() {
            return;
        }
        // Pane indices can shift when a background shell exits. Dismiss an
        // index-based confirmation rather than letting it target a neighbour.
        if matches!(
            self.pending_close,
            Some(CloseTarget::Pane(..)) | Some(CloseTarget::Tab(_))
        ) {
            self.pending_close = None;
        }
        let removed = t.panes[pi].id;
        if t.panes.len() == 1 {
            self.remember_closed(ti); // its last pane: the tab goes with it
        }
        dismiss_paste_for(&mut self.pending_paste, &[removed]);
        let Some(t) = self.tabs.get_mut(ti) else {
            return;
        };
        let mut pane = t.panes.remove(pi);
        t.layout.remove(pi);
        drop_log_notice(&mut self.config_notice, &pane.session);
        pane.session.kill();
        if t.panes.is_empty() {
            let gone = self.tabs.remove(ti);
            if self.tabs.is_empty() {
                self.quit(el);
                return;
            }
            self.after_tab_removed(ti, gone.group);
        } else {
            // a pane before the focused one closing must not hand the keys to
            // its neighbour
            t.focused = focused_after_remove(t.focused, pi, t.panes.len());
            // the layout changed under the zoom: show the panes that are left
            t.zoomed = false;
            if t.panes.len() < 2 {
                t.broadcast = false; // nothing left to broadcast to
            }
        }
        self.relayout_active();
        self.sync_focus(None);
        self.request_redraw();
    }

    /// Tab `ti` (of group `gid`) has just left `self.tabs`, which is not
    /// empty: pick what is shown next, staying in the group while it has
    /// tabs (`groups::after_close`), and drop the group once it has none.
    fn after_tab_removed(&mut self, ti: usize, gid: u32) {
        self.mru.removed(ti);
        if self.side_section() == side::Section::Tabs {
            self.side.tab_removed(ti, self.tabs.len());
        }
        let (shifted, was_active) = active_after_remove(self.active, ti, self.tabs.len());
        self.active = groups::after_close(was_active, shifted, gid, &self.tab_groups(), &self.mru);
        self.mru.touch(self.active);
        self.groups.prune(&self.tab_groups());
        if was_active {
            self.enter_tab(); // on screen now, perhaps from another group
        }
    }

    /// Each tab's group id, in tab order.
    fn tab_groups(&self) -> Vec<u32> {
        self.tabs.iter().map(|t| t.group).collect()
    }

    /// The group on screen: the active tab's.
    fn active_group(&self) -> u32 {
        self.tabs
            .get(self.active)
            .map_or_else(|| self.groups.first(), |t| t.group)
    }

    /// The tabs the bar shows (the active group's), as indices into
    /// `self.tabs`, and where the active tab sits among them.
    fn visible_tabs(&self) -> (Vec<usize>, usize) {
        let vis = groups::members(&self.tab_groups(), self.active_group());
        let pos = vis.iter().position(|&i| i == self.active).unwrap_or(0);
        (vis, pos)
    }

    /// The bar's labels, the active group's tabs only — the same list the
    /// renderer measured, so hit tests land where the tabs were drawn.
    pub(crate) fn visible_labels(&self) -> (Vec<String>, usize) {
        let (vis, pos) = self.visible_tabs();
        (vis.iter().map(|&i| self.tabs[i].label()).collect(), pos)
    }

    /// The optional countdown drawn beside a tab's title. `command_timeout`
    /// is a visual deadline, not a kill timer: after zero the tab says
    /// `timeout` and the command keeps running.
    fn command_timeout_text(&self, tab: &Tab, now: Instant) -> Option<String> {
        let timeout = self.config.command_timeout.filter(|secs| *secs > 0)?;
        let started = tab.panes.get(tab.focused)?.frame.cmd_started?;
        let left = command_timeout_remaining(started, now, timeout);
        Some(if left == 0 {
            tr("انتهت المهلة", "timeout").to_string()
        } else {
            format!("{left}s")
        })
    }

    /// A quiet command still needs one paint per second while its countdown
    /// is moving. Once it says `timeout`, there is nothing left to tick.
    fn command_timeout_ticking(&self, now: Instant) -> bool {
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        let Some(timeout) = self.config.command_timeout.filter(|secs| *secs > 0) else {
            return false;
        };
        tab.panes
            .get(tab.focused)
            .and_then(|pane| pane.frame.cmd_started)
            .is_some_and(|started| command_timeout_remaining(started, now, timeout) > 0)
    }

    /// The group chip's text and its amber dot, while there is more than
    /// one group: one group is the plain tab bar, unchanged.
    fn group_chip(&self) -> Option<(String, bool)> {
        if self.groups.len() < 2 {
            return None;
        }
        let g = self.active_group();
        let elsewhere = self.tabs.iter().any(|t| t.group != g && t.attention);
        Some((self.groups.label(g), elsewhere))
    }

    /// Show group `gid` at the tab it was last on (else its first tab).
    fn show_group(&mut self, gid: u32) {
        let members = groups::members(&self.tab_groups(), gid);
        let Some(&first) = members.first() else {
            return;
        };
        let target = self.mru.most_recent(&members).unwrap_or(first);
        self.switch_tab(target);
    }

    /// Ctrl+Shift+PageDown / PageUp and the chip: the next or previous group.
    fn step_group(&mut self, back: bool) {
        let target = self.groups.neighbor(self.active_group(), back);
        if target != self.active_group() {
            self.show_group(target);
        }
    }

    /// Ctrl+Shift+G: a new group, opened on one fresh tab in the active
    /// pane's directory (the same start NewTab gives).
    fn new_group(&mut self) {
        let cwd = self.session().and_then(|s| s.spawn_cwd());
        self.spawn_group = Some(self.groups.add());
        self.spawn_tab(cwd);
        self.spawn_group = None;
        // a failed spawn leaves the new group empty: drop it again
        self.groups.prune(&self.tab_groups());
        self.request_redraw();
    }

    /// Reorder the active tab one slot within its group (Phase C): swap it
    /// with its neighbour in the tab vector, follow it, and remap the MRU.
    /// Groups ride along with their tabs; the bar order is the tab order.
    fn move_active_tab(&mut self, back: bool) {
        self.cancel_tab_drag(); // it names tabs by their place
        let (vis, pos) = self.visible_tabs();
        if vis.is_empty() {
            return;
        }
        let target = if back {
            pos.saturating_sub(1)
        } else {
            (pos + 1).min(vis.len() - 1)
        };
        if target == pos {
            return;
        }
        let from = self.active;
        let to = vis[target];
        self.tabs.swap(from, to);
        self.active = to;
        self.mru.remap(&|i| {
            if i == from {
                to
            } else if i == to {
                from
            } else {
                i
            }
        });
        self.save_state();
        self.request_redraw();
    }

    /// Phase C2: a tab drag owns the pointer. Past the threshold it engages
    /// and tracks the drop slot; the insertion caret follows the pointer.
    fn drag_tab_motion(&mut self, position: PhysicalPosition<f64>) {
        // taken, so that showing the other tab does not cancel it
        let Some(mut d) = self.tab_drag.take() else {
            return;
        };
        let threshold = self
            .renderer
            .as_ref()
            .map_or(8.0, |r| (r.cell_w * 0.6).max(6.0) as f64);
        let over = self.over_panes(d.start, position);
        if let (Some(under), Some(position)) = (d.under, over) {
            d.engaged = true;
            self.show_tab(under);
            let dock = self.dock_at(d.tab, position);
            d.dock = dock.map(|(at, _)| at);
            self.tab_drag = Some(d);
            if let Some(r) = self.renderer.as_mut() {
                r.drag_tab_x = None;
                r.pane_swap_rect = dock.map(|(_, half)| half);
            }
            self.request_redraw();
            return;
        }
        d.dock = None;
        if let Some(r) = self.renderer.as_mut() {
            r.pane_swap_rect = None;
        }
        self.show_tab(d.tab); // back on the bar
        self.tab_drag = Some(d);
        if !d.engaged {
            if (position.x - d.start.x).abs() < threshold {
                return;
            }
            d.engaged = true;
        }
        let (labels, pos_active) = self.visible_labels();
        let titles: Vec<&str> = labels.iter().map(String::as_str).collect();
        let width = self
            .window
            .as_ref()
            .map_or(0, |w| w.inner_size().width as usize);
        let spans = self
            .renderer
            .as_ref()
            .map_or_else(Vec::new, |r| r.tab_rects(width, &titles, pos_active));
        d.target = crate::chrome::tab_drop_target(&spans, position.x, lang::rtl());
        // the caret sits at the leading edge of the target slot, or the row's
        // end when the target is past the last drawn tab
        let x = spans
            .iter()
            .find(|&&(i, ..)| i == d.target)
            .map(|&(_, sx, sw)| if lang::rtl() { sx + sw } else { sx })
            .or_else(|| {
                let &(_, sx, sw) = spans.last()?;
                Some(if lang::rtl() { sx } else { sx + sw })
            });
        self.tab_drag = Some(d);
        if let Some(r) = self.renderer.as_mut() {
            r.drag_tab_x = x;
        }
        self.request_redraw();
    }

    /// Phase C2: release an engaged drag — step the dragged tab to its drop
    /// slot with the keyboard primitive, so MRU, groups and the saved layout
    /// follow the already-tested path.
    fn drop_tab_drag(&mut self, d: TabDrag) {
        if self.active != d.tab {
            self.switch_tab(d.tab);
        }
        let (vis, pos) = self.visible_tabs();
        let target = d.target.min(vis.len().saturating_sub(1));
        let back = target < pos;
        for _ in 0..pos.abs_diff(target) {
            self.move_active_tab(back);
        }
    }

    /// Which tab a drag of tab `i` shows when it reaches the panes: the one
    /// on screen, or if that is `i` itself, the one before it.
    pub(crate) fn tab_under_drag(&self, i: usize) -> Option<usize> {
        if self.active != i {
            return Some(self.active);
        }
        let (mut others, _) = self.visible_tabs();
        others.retain(|&t| t != i);
        let last = self.mru.most_recent(&others);
        last.or_else(|| others.first().copied())
    }

    /// Where a tab drag points among the panes, or `None` while it is on the
    /// bar. A press that slips two rows down is still a click. Past an outer
    /// edge counts as that edge: a hand that overshoots means the same.
    fn over_panes(
        &self,
        start: PhysicalPosition<f64>,
        at: PhysicalPosition<f64>,
    ) -> Option<PhysicalPosition<f64>> {
        let (x, y, w, h) = self.content_rect()?;
        let slip = self.renderer.as_ref()?.cell_h as f64 * 2.0;
        if at.y < y as f64 || at.y - start.y < slip {
            return None;
        }
        Some(PhysicalPosition::new(
            at.x.clamp(x as f64, (x + w - 1) as f64),
            at.y.min((y + h - 1) as f64),
        ))
    }

    /// The edge under the pointer where tab `from` can go, and the place it
    /// would take there. A zoomed pane takes no tab: the others are hidden,
    /// so the place could not be shown.
    fn dock_at(
        &self,
        from: usize,
        at: PhysicalPosition<f64>,
    ) -> Option<(layout::Dock, render::Rect)> {
        let tab = self.tabs.get(self.active).filter(|t| !t.zoomed)?;
        let pane = self.pane_at(at)?;
        let rect = *self.pane_rects().get(pane)?;
        let side = layout::Side::at(rect, at.x, at.y)?;
        let dock = layout::Dock { pane, side };
        let tree = self.docked_layout(from, self.active, dock)?;
        let (had, more) = (tab.panes.len(), self.tabs.get(from)?.panes.len());
        let all = tree.rects_spaced(self.content_rect()?, had + more, self.split_gaps());
        let place = all[had..].iter().copied().reduce(|a, b| {
            let (x, y) = (a.0.min(b.0), a.1.min(b.1));
            let (right, low) = ((a.0 + a.2).max(b.0 + b.2), (a.1 + a.3).max(b.1 + b.3));
            (x, y, right - x, low - y)
        })?;
        Some((dock, place))
    }

    /// Tab `into`'s tree with tab `from` docked in it, if it has the room.
    fn docked_layout(&self, from: usize, into: usize, at: layout::Dock) -> Option<layout::Node> {
        let (Some(a), Some(b)) = (self.tabs.get(into), self.tabs.get(from)) else {
            return None;
        };
        if from == into || a.panes.len() + b.panes.len() > MAX_PANES_PER_TAB {
            return None;
        }
        let r = self.renderer.as_ref()?;
        let room = layout::Room {
            content: self.content_rect()?,
            gaps: self.split_gaps(),
            min: (r.cell_w * MIN_SPLIT_CELLS.0, r.cell_h * MIN_SPLIT_CELLS.1),
        };
        a.layout
            .dock(a.panes.len(), at, &b.layout, b.panes.len(), room)
    }

    /// Tab `from` was dropped on the edge of a pane of tab `into`: its panes
    /// go there with their programs running, and the tab is gone. `false` when
    /// it no longer fits.
    pub(crate) fn dock_tab(&mut self, from: usize, into: usize, at: layout::Dock) -> bool {
        let Some(tree) = self.docked_layout(from, into, at) else {
            return false;
        };
        self.abandon_mouse();
        if matches!(
            self.pending_close,
            Some(CloseTarget::Pane(..)) | Some(CloseTarget::Tab(_))
        ) {
            self.pending_close = None; // it names a tab by its place
        }
        let moved = self.tabs.remove(from);
        self.mru.removed(from);
        let into = if from < into { into - 1 } else { into };
        let t = &mut self.tabs[into];
        t.focused = t.panes.len() + moved.focused;
        t.panes.extend(moved.panes);
        t.layout = tree;
        t.zoomed = false;
        // typing to every pane was asked for without these ones
        t.broadcast = false;
        self.active = into;
        self.mru.touch(into);
        self.groups.prune(&self.tab_groups());
        self.enter_tab();
        self.relayout_active();
        self.sync_focus(None);
        self.save_state();
        self.request_redraw();
        true
    }

    /// Cancel a tab drag and drop its caret (resize, focus loss, release).
    /// The tab that was pressed is on screen again.
    fn cancel_tab_drag(&mut self) {
        if let Some(d) = self.tab_drag.take() {
            if d.under == Some(self.active) {
                self.show_tab(d.tab);
            }
        }
        if let Some(r) = self.renderer.as_mut() {
            r.drag_tab_x = None;
            r.pane_swap_rect = None;
        }
    }

    /// The pane whose rect holds `pos`, if any (Phase C3a hit test).
    fn pane_at(&self, pos: PhysicalPosition<f64>) -> Option<usize> {
        let r = self.renderer.as_ref()?;
        let rects = self.pane_rects();
        Some(mouse::cell_at(pos.x, pos.y, &rects, r.cell_w as f64, r.cell_h as f64)?.pane)
    }

    /// Phase C3a/C3b: a pane drag tracks the pane under the pointer and
    /// outlines it (swap preview). Off the pane grid the outline drops and
    /// the drag becomes a detach intent (release pulls the pane into a tab).
    fn pane_swap_motion(&mut self, position: PhysicalPosition<f64>) {
        let Some(mut s) = self.pane_swap else {
            return;
        };
        let over = self.pane_at(position);
        if let Some(pi) = over {
            s.target = pi;
        }
        s.engaged = over != Some(s.src);
        let outline = over
            .filter(|&pi| pi != s.src)
            .and_then(|pi| self.pane_rects().get(pi).copied());
        self.pane_swap = Some(s);
        if let Some(r) = self.renderer.as_mut() {
            r.pane_swap_rect = outline;
        }
        self.request_redraw();
    }

    /// Phase C3a: exchange two panes' layout slots (their sessions stay put).
    fn swap_panes(&mut self, a: usize, b: usize) {
        let swapped = self.tabs.get_mut(self.active).is_some_and(|t| {
            if a >= t.panes.len() || b >= t.panes.len() {
                return false;
            }
            t.layout.swap(a, b);
            true
        });
        if swapped {
            // the slots can differ in size, and each program is told its own
            self.relayout_active();
            self.save_state();
            self.request_redraw();
        }
    }

    /// Cancel a pane swap drag and drop its outline.
    fn cancel_pane_swap(&mut self) {
        self.pane_swap = None;
        if let Some(r) = self.renderer.as_mut() {
            r.pane_swap_rect = None;
        }
    }

    /// Phase C3b: pull pane `pi` of tab `ti` out into a new tab, keeping its
    /// live session. The source tree renumbers (`Node::remove`); a tab keeps
    /// at least one pane, so detaching the only pane is a no-op.
    fn detach_pane(&mut self, ti: usize, pi: usize) {
        if matches!(
            self.pending_close,
            Some(CloseTarget::Pane(..)) | Some(CloseTarget::Tab(_))
        ) {
            self.pending_close = None;
        }
        let pane = {
            let Some(t) = self.tabs.get_mut(ti) else {
                return;
            };
            if pi >= t.panes.len() || t.panes.len() < 2 {
                return;
            }
            let pane = t.panes.remove(pi);
            t.layout.remove(pi);
            t.focused = focused_after_remove(t.focused, pi, t.panes.len());
            t.zoomed = false;
            if t.panes.len() < 2 {
                t.broadcast = false;
            }
            pane
        };
        dismiss_paste_for(&mut self.pending_paste, &[pane.id]);
        // a new tab in the same group adopts the live pane (no session kill)
        self.adopt_tab(None, pane, None);
        self.save_state();
        self.request_redraw();
    }

    /// Move the active tab into group `gid` (`None`: a new group). The
    /// view follows the tab; a group it leaves empty is dropped.
    fn move_tab_to_group(&mut self, gid: Option<u32>) {
        let gid = match gid {
            Some(g) if self.groups.contains(g) => g,
            Some(_) => return,
            None => self.groups.add(),
        };
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        t.group = gid;
        self.groups.prune(&self.tab_groups());
        self.mru.touch(self.active);
        self.save_state();
        self.request_redraw();
    }

    fn open_rename_group(&mut self) {
        let current = self
            .groups
            .name(self.active_group())
            .unwrap_or_default()
            .to_string();
        self.open_palette_rows(
            PaletteMode::Rename(RenameTarget::Group),
            current,
            Vec::new(),
        );
    }

    fn rename_group(&mut self, name: Option<String>) {
        let g = self.active_group();
        self.groups
            .set_name(g, name.as_deref().and_then(clean_tab_name));
        self.save_state();
        self.request_redraw();
    }

    fn switch_tab(&mut self, idx: usize) {
        self.show_tab(idx);
        self.mru.touch(self.active);
    }

    /// Show tab `idx` without touching the MRU history — the Ctrl+Tab walk
    /// passes through tabs; only the one it ends on (Ctrl released) counts.
    fn show_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() || idx == self.active {
            return;
        }
        self.abandon_mouse();
        self.active = idx;
        self.enter_tab();
        self.relayout_active(); // this tab's layout may differ
        self.sync_focus(None);
        self.request_redraw();
    }

    /// A tab as a restart, or [`Self::reopen_tab`], brings it back.
    fn saved_tab(&self, t: &Tab) -> SavedTab {
        let (orientation, weights) = saved_split(&t.layout);
        SavedTab {
            // The folder the pane actually lives in: the shell's report, else
            // the folder it started in. Saving only the report wrote `null`
            // for every shell that never sends OSC 7/9;9. spawn_cwd already
            // refuses paths we would refuse to start in (BAYAN-015).
            cwds: t.panes.iter().map(|p| p.session.spawn_cwd()).collect(),
            weights,
            orientation,
            focused: t.focused,
            layout: Some(t.layout.clone()),
            name: t.name.clone(),
            group: self.groups.position(t.group).unwrap_or(0),
            color: t.color,
            shells: saved_shells(
                t.panes.iter().map(|p| p.command.as_str()),
                &self.config.shell_program(),
            ),
        }
    }

    /// Keep what [`Self::reopen_tab`] needs of a tab that is about to close.
    fn remember_closed(&mut self, ti: usize) {
        let Some(t) = self.tabs.get(ti) else { return };
        let mut saved = self.saved_tab(t);
        // the shell each pane had, by name: the default may be another by then
        saved.shells = t.panes.iter().map(|p| Some(p.command.clone())).collect();
        let closed = ClosedTab {
            saved,
            group: t.group,
            group_name: self.groups.name(t.group).map(str::to_string),
            profiles: t.panes.iter().map(|p| p.profile.clone()).collect(),
        };
        remember_closed_tab(&mut self.closed_tabs, closed);
    }

    /// Ctrl+Shift+T: the tab closed last comes back with its splits, folders,
    /// shells and name. Shells only: what ran in them is not started again.
    /// With nothing to bring back the keys open a new tab, as they did before
    /// there was anything to reopen.
    fn reopen_tab(&mut self) {
        let Some(closed) = self.closed_tabs.pop() else {
            let cwd = self.session().and_then(|s| s.spawn_cwd());
            self.spawn_tab(cwd);
            self.request_redraw();
            return;
        };
        let default = self.spawn_shell();
        let installed = self.shell_profiles.clone();
        let mut saved = closed.saved.clone();
        if !closed.comes_back_whole(&default, &installed) {
            // an SSH tab comes back as a local shell: it must not wear the
            // name of the server
            saved.name = None;
        }
        let (group, profiles) = (closed.group, closed.profiles.clone());
        self.groups.revive(group, closed.group_name.clone());
        if self.open_saved_tab(saved, group, profiles, &default, &installed) {
            self.relayout_active();
            self.sync_focus(None);
        } else {
            // no shell started, and one may the next time
            self.closed_tabs.push(closed);
        }
        self.groups.prune(&self.tab_groups()); // no shell started: no group either
        self.request_redraw();
    }

    fn save_state(&mut self) -> bool {
        // Every caller (close, rename, group assign) comes through here.
        // An elevated process must not create or replace session.json.
        if !elevate::may_write_bayan(self.elevated) {
            return true;
        }
        // Closing while discovery is pending must not replace the saved
        // session with an empty window that has not restored it yet.
        if self.startup_pending {
            return true;
        }
        let Some(path) = state_path() else {
            return true;
        };
        let state = SavedState {
            tabs: self.tabs.iter().map(|t| self.saved_tab(t)).collect(),
            active: self.active,
            groups: if self.groups.len() > 1 {
                self.groups.iter().map(|g| g.name.clone()).collect()
            } else {
                // one group saves as before: the file stays readable by
                // a build without groups, and its name (if any) is kept
                self.groups
                    .iter()
                    .filter_map(|g| g.name.clone().map(Some))
                    .collect()
            },
            window: self.normal_geom.map(|g| WindowGeom {
                maximized: self.window.as_ref().is_some_and(|w| w.is_maximized()),
                ..g
            }),
            window_id: None,
            others: Vec::new(),
        };
        if let Err(error) = self.session_file.save(&path, state) {
            self.report_error(
                tr("تعذر حفظ الجلسة", "Could not save the session"),
                &error.to_string(),
            );
            return false;
        }
        true
    }

    /// Note the window's current rectangle if it is in its normal state
    /// (moved or resized by the user, not maximized).
    fn track_geometry(&mut self) {
        let Some(w) = &self.window else { return };
        // full screen is not a rectangle to come back to either
        if w.is_maximized() || w.is_minimized().unwrap_or(false) || w.fullscreen().is_some() {
            return;
        }
        let (Ok(pos), size) = (w.outer_position(), w.inner_size()) else {
            return;
        };
        if size.width > 0 && size.height > 0 {
            self.normal_geom = Some(WindowGeom {
                x: pos.x,
                y: pos.y,
                w: size.width,
                h: size.height,
                maximized: false,
                scale: w.scale_factor() as f32,
            });
        }
    }

    /// Restore only after the background shell inventory is available.
    fn start_sessions(&mut self) {
        if !self.startup_pending
            || self.window.is_none()
            || (self.config.restore_tabs.unwrap_or(false) && !self.shell_profiles_ready)
        {
            return;
        }
        self.startup_pending = false;
        // the PTY + conhost + PowerShell chain is the slowest dependency:
        // start it immediately with a default grid; the exact grid follows
        // once cell metrics exist (EasyTer starts 110x32 the same way).
        // Start one fresh tab unless saved-tab restoration is explicitly enabled.
        // `#45` opens `--cwd` as the active tab after any restored tabs. A
        // profile or a `--` command rides on that same tab; with neither, and
        // no folder, startup is unchanged.
        if !self.elevated && !self.config.restore_tabs.unwrap_or(false) {
            if let Some(path) = state_path() {
                self.session_file.drop_ended(&path);
            }
        }
        let explicit = self.start_dir.is_some()
            || self.start_profile.is_some()
            || self.start_command.is_some();
        if explicit {
            if !self.elevated && self.config.restore_tabs.unwrap_or(false) {
                self.set_corrupt_session_aside();
            }
            // Elevated: do not replay session.json. Its commands and folders
            // were written by a process that was not elevated.
            if elevate::may_restore_saved_tabs(
                self.elevated,
                self.config.restore_tabs.unwrap_or(false),
                state_path().is_some_and(|p| session_file::Window::has_waiting(&p)),
            ) {
                self.restore_state();
            }
            let default = self.spawn_shell();
            let process = cli::launch_process(
                self.start_profile.as_ref().map(|p| p.command.as_str()),
                self.start_command.as_deref(),
                &default,
            );
            // `--` replaces the shell, so it also replaces the profile. An
            // explicit `-d` wins over the profile's folder; the folder wins
            // over the cwd a split would inherit.
            let profile = if self.start_command.is_some() {
                None
            } else {
                self.start_profile.clone()
            };
            let cwd = self
                .start_dir
                .clone()
                .or_else(|| profile.as_ref().and_then(|p| p.cwd.clone()));
            self.spawn_tab_profile(
                cwd,
                &process.command_line,
                process.raw_argv.as_deref(),
                None,
                profile,
            );
        } else if self.elevated {
            let shell = self.spawn_shell();
            self.spawn_tab_command(self.config.startup_dir(), &shell, None);
        } else {
            self.restore_state();
        }
        if self.tabs.is_empty() {
            // The configured shell is gone. A window without a tab has no bar
            // and no settings to mend that with; every Windows has cmd.
            self.spawn_tab_command(self.config.startup_dir(), "cmd.exe", None);
        }
        // debug hook: BAYAN_SPLIT=1 opens the first tab pre-split, so the
        // pane machinery can be verified without injecting any input
        if dev_hook("BAYAN_SPLIT").is_some() {
            self.split(Orientation::Row);
        }
        // debug hook: BAYAN_GROUPS=1 adds a second tab to the first group,
        // then a second group of one tab, which stays on screen — the chip,
        // the per-group bar and the group rows, reachable without input
        if dev_hook("BAYAN_GROUPS").is_some() {
            self.spawn_tab(None);
            self.new_group();
        }
        // debug hook: BAYAN_MENU=<menu|shells|history|themes> opens the
        // right-click menu in the window's middle, and that menu inside it
        if let Some(v) = dev_hook("BAYAN_MENU") {
            self.debug_menu = v.to_str().map(str::to_string);
        }
        // debug hook: BAYAN_SHELLS=1 opens the tab bar's shell menu as a
        // right-click on the bar would, anchored inside the bar; it fills
        // in when shell detection reports
        if dev_hook("BAYAN_SHELLS").is_some() {
            self.cursor_pos = PhysicalPosition::new(240.0, 20.0);
            self.open_shell_menu();
        }
        // debug hook: BAYAN_SIDE=<tabs|files|changes> starts with the side
        // panel open on that list, config.json untouched
        if let Some(v) = dev_hook("BAYAN_SIDE") {
            self.config.side_panel.open = true;
            self.config.side_panel.section = v.to_string_lossy().into_owned();
            self.relayout_active();
        }
        if dev_hook("BAYAN_COCKPIT").is_some() {
            self.cockpit = true;
            self.cockpit_sel = self.active;
        }
        if dev_hook("BAYAN_GUARD").is_some() {
            self.arm_pending_paste("echo one\necho two\necho three\n".into(), None);
        }
        if dev_hook("BAYAN_SETTINGS").is_some() {
            self.settings = Some(0);
            self.settings_query = String::new();
            self.settings_focus = None;
            self.settings_menu = None;
        }
        if dev_hook("BAYAN_SHORTCUTS").is_some() {
            self.open_shortcuts();
        }
        // BAYAN_TYPE=<text>: feed text into the first pane's PTY — the
        // visual-verification hook (ligatures, shaping) with no keyboard
        if let Some(v) = dev_hook("BAYAN_TYPE") {
            if let Some(t) = v.to_str() {
                let t = t.to_string();
                if let Some(s) = self.session_mut() {
                    s.write(t.as_bytes());
                }
                // BAYAN_COMPLETE=1: then Tab, once cmd has echoed all of it
                self.debug_complete = dev_hook("BAYAN_COMPLETE").map(|_| t);
            }
        }
        // BAYAN_AWAKE=1: the row that keeps the PC awake, for the next command
        if dev_hook("BAYAN_AWAKE").is_some() {
            self.toggle_awake();
        }
        // BAYAN_OUTPUT_LINES=<query>: press Enter on what BAYAN_TYPE typed,
        // then list the lines of its output that hold the query
        if let Some(v) = dev_hook("BAYAN_OUTPUT_LINES") {
            let after = Instant::now() + std::time::Duration::from_secs(1);
            self.debug_output = v.to_str().map(|q| (q.to_string(), after));
        }
        // BAYAN_PASTE=<text>: put text on the clipboard and right-click the
        // focused pane once the renderer exists, so right-click paste can
        // be verified without injecting mouse input. It replaces whatever
        // was on the clipboard.
        if let Some(v) = dev_hook("BAYAN_PASTE") {
            self.debug_paste = v.to_str().map(str::to_string);
        }
        // BAYAN_SPELL=menu|<n>: right-click the first misspelled word, or take
        // the first suggestion for n of them, without injecting input
        if let Some(v) = dev_hook("BAYAN_SPELL") {
            self.debug_spell = match v.to_str() {
                Some("menu") => Some(DebugSpell::Menu),
                n => n.and_then(|n| n.parse().ok()).map(DebugSpell::Fix),
            };
        }
        // BAYAN_POSH=1: open the prompt picker at startup (capture without keys)
        if dev_hook("BAYAN_POSH").is_some() {
            self.open_posh();
        }
        // BAYAN_PALETTE=<query|1>: open the palette at startup, so it can be
        // captured without injecting keystrokes (the debug-hook rule)
        if let Some(v) = dev_hook("BAYAN_PALETTE") {
            let q = v.to_str().unwrap_or("").to_string();
            self.open_palette(if q == "1" { String::new() } else { q });
        }
        // BAYAN_PROJECT_SEARCH=<query>: open the project-search palette at
        // startup with the query already walking the pane's folder, so hits
        // can be captured without injecting keystrokes (the debug-hook rule)
        if let Some(v) = dev_hook("BAYAN_PROJECT_SEARCH") {
            let q = v.to_str().unwrap_or("").to_string();
            self.open_project_search();
            if self.project.is_some() {
                if let Some(p) = self.palette.as_mut() {
                    p.query = q;
                    p.rewind();
                }
                self.sync_project_search();
            }
        }
        // BAYAN_TOAST=<title|1>: fire a sample toast at startup (M19
        // verification; a custom value becomes the title, so direction
        // experiments run without rebuilding)
        #[cfg(windows)]
        if let Some(v) = dev_hook("BAYAN_TOAST") {
            if let Some(h) = self.hwnd() {
                let t = v.to_str().unwrap_or("1");
                let title = if t == "1" {
                    tr("اكتمل الأمر", "Command finished")
                } else {
                    t
                };
                let ok = toast::show(
                    h,
                    title,
                    tr(
                        "بيان — إشعار تجريبي (M19)",
                        "Bayan — test notification (M19)",
                    ),
                );
                eprintln!("bayan: BAYAN_TOAST show accepted={ok}");
            }
        }
        // BAYAN_PICK_THEME=<n>: open settings and apply theme n, so a click's
        // live effect can be verified in a screenshot without input injection
        if let Some(v) = dev_hook("BAYAN_PICK_THEME") {
            self.settings = Some(0);
            self.settings_query = String::new();
            self.settings_focus = None;
            self.settings_menu = None;
            if let Some(n) = v.to_str().and_then(|s| s.parse::<usize>().ok()) {
                self.apply_theme(n);
            }
        }
        // BAYAN_TAP=<n>: after the prompt is quiet, deliver n keys through
        // type_key (a, Backspace, a, Backspace, …). This is the CI latency
        // path. It does not write the PTY behind key_sent the way BAYAN_TYPE does.
        if let Some(v) = dev_hook("BAYAN_TAP") {
            match v
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|n| *n > 0)
            {
                Some(n) => self.tap = Some(TapPlan::new(n.min(200))),
                None => eprintln!("bayan: BAYAN_TAP ignored (want a positive count)"),
            }
        }
        // BAYAN_IDLE_BUSY=1: a second tab stays in the background and keeps
        // producing output, so the minimized-redraw probe has a busy tab.
        if dev_hook("BAYAN_IDLE_BUSY").is_some() {
            self.arm_idle_busy();
        }
        // BAYAN_TABS=<n>: n tabs in all, for the many-tabs memory probe.
        // The first tab stays active so the others are background tabs.
        if let Some(v) = dev_hook("BAYAN_TABS") {
            match v.to_str().and_then(|s| s.parse::<usize>().ok()) {
                Some(n) if n >= 1 => {
                    for _ in self.tabs.len()..n.min(32) {
                        self.spawn_start_like_tab();
                    }
                    self.switch_tab(0);
                }
                _ => eprintln!("bayan: BAYAN_TABS ignored (want a positive count)"),
            }
        }
        // Pictures pasted days ago, from windows that are long closed.
        if elevate::may_write_bayan(self.elevated) && pasted::folder().is_dir() {
            std::thread::spawn(|| {
                pasted::sweep(&pasted::folder(), std::time::SystemTime::now());
            });
        }
        // BAYAN_REOPEN=1: close the first tab beside a new one, then bring it
        // back, as × and Ctrl+Shift+T would.
        if dev_hook("BAYAN_REOPEN").is_some() {
            self.spawn_tab(None);
            self.drop_tab(0);
            self.reopen_tab();
        }
        crate::prof::mark("session spawned");
        // the window exists now; if it is already focused and a pane has
        // 1004, say so. has_focus is the same check a later rebase uses.
        self.sync_focus(None);
        if self.renderer.is_some() {
            if let Some(text) = self.debug_paste.take() {
                self.debug_right_click_paste(text);
            }
            self.debug_open_menu();
        }
        self.request_redraw();
    }

    /// Open a tab with a saved one's shells, folders, layout, focus, name and
    /// colour. `false` when no shell started.
    fn open_saved_tab(
        &mut self,
        mut st: SavedTab,
        group: u32,
        profiles: Vec<Option<shells::Shell>>,
        default: &str,
        installed: &[shells::Shell],
    ) -> bool {
        let before = self.tabs.len();
        let mut cwds = std::mem::take(&mut st.cwds).into_iter();
        let mut shells = std::mem::take(&mut st.shells).into_iter();
        let mut shell = || restored_shell(shells.next().flatten(), default, installed);
        self.spawn_group = Some(group);
        let cwd = cwds.next().flatten();
        let first = shell();
        // its environment and badge, only with the command they belong to
        let mut profiles = profiles.into_iter();
        let mut profile_of = |cmd: &str| profiles.next().flatten().filter(|p| p.command == cmd);
        let profile = profile_of(&first);
        self.spawn_tab_profile(cwd.clone(), &first, None, None, profile);
        if self.tabs.len() == before && first != default {
            // the saved shell is gone (PowerShell 7 uninstalled, a WSL distro
            // removed): the tab still comes back
            self.spawn_group = Some(group);
            self.spawn_tab(cwd);
        }
        self.spawn_group = None;
        // N-05: the first shell of this saved tab is what creates it. If that
        // spawn fails, its extra panes, layout, focus and name must not land
        // on another tab. A tab that did open is the active one, and with
        // `new_tab_position` not always the last.
        let started = self.tabs.len() == before + 1;
        let panes_now = self.tabs.get(self.active).map_or(0, |t| t.panes.len());
        let plan = plan_restored_tab(started, panes_now, cwds.len());
        if !plan.apply {
            return false; // its shell failed: no tab to fill in
        }
        for cwd in cwds.take(plan.extra) {
            // re-split with the saved axis; weights come after
            let cmd = shell();
            let profile = profile_of(&cmd);
            let pane = self
                .spawn_pane_launch(cwd.as_deref(), &cmd, None, profile.as_ref())
                .or_else(|| self.spawn_pane(cwd.as_deref()));
            if let (Some(pane), Some(t)) = (pane, self.tabs.get_mut(self.active)) {
                t.panes.push(pane);
            }
        }
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.layout = restored_layout(&st, t.panes.len());
            t.focused = st.focused.min(t.panes.len().saturating_sub(1));
            t.name = st.name.as_deref().and_then(clean_tab_name);
            t.color = st.color.filter(|&c| menu::tab_color(c).is_some());
        }
        true
    }

    /// Move a session file that cannot be read out of the way of the next
    /// save, and say so.
    fn set_corrupt_session_aside(&self) {
        if let Some(notice) = quarantine_corrupt_session() {
            #[cfg(windows)]
            if let Some(h) = self.hwnd() {
                toast::show(h, tr("الجلسة", "Session"), &notice);
            }
            #[cfg(not(windows))]
            eprintln!("bayan: {notice}");
        }
    }

    fn restore_state(&mut self) {
        if !self.config.restore_tabs.unwrap_or(false) || self.new_window {
            self.spawn_tab(None);
            return;
        }
        self.set_corrupt_session_aside();
        let saved = state_path().and_then(|p| self.session_file.take(&p));
        match saved {
            Some(state) if !state.tabs.is_empty() => {
                let group_count = state.groups.len().max(1);
                self.groups = groups::Groups::restored(
                    state
                        .groups
                        .iter()
                        .map(|n| n.as_deref().and_then(clean_tab_name))
                        .collect(),
                );
                // BAYAN-014: a session.json with hundreds of tabs (a bug, a
                // hand edit, a planted file) must not spawn hundreds of shells
                let default = self.config.shell_program();
                let installed = self.shell_profiles.clone();
                for st in state.tabs.into_iter().take(MAX_RESTORED_TABS) {
                    // an index past the saved groups (a hand edit) joins
                    // the first group rather than inventing one
                    let group = if st.group < group_count { st.group } else { 0 };
                    self.open_saved_tab(st, group as u32, Vec::new(), &default, &installed);
                }
                if self.tabs.is_empty() {
                    self.groups = groups::Groups::new();
                    self.spawn_tab(None);
                    return;
                }
                // groups whose every tab failed to come back are dropped
                self.groups.prune(&self.tab_groups());
                self.active = state.active.min(self.tabs.len().saturating_sub(1));
                self.mru.touch(self.active);
                self.relayout_active();
            }
            _ => self.spawn_tab(None),
        }
    }

    fn term_mode(&self) -> TermMode {
        self.session().map_or(TermMode::empty(), |s| s.mode_flags())
    }

    fn note_held_away(&mut self, event: &KeyEvent) {
        let key = event.physical_key;
        if !self.keys_held_away.contains(&key) {
            self.keys_held_away.push(key);
        }
    }

    /// `true` when this key's press never reached the PTY.
    fn take_held_away(&mut self, event: &KeyEvent) -> bool {
        self.take_held_away_key(event.physical_key)
    }

    fn take_held_away_key(&mut self, key: winit::keyboard::PhysicalKey) -> bool {
        if let Some(i) = self.keys_held_away.iter().position(|k| *k == key) {
            self.keys_held_away.swap_remove(i);
            true
        } else {
            false
        }
    }

    fn encode_key_event(&self, event: &KeyEvent, released: bool) -> Option<Vec<u8>> {
        self.encode_key_event_for(event, released, self.term_mode())
    }

    /// The same encoding against another pane's modes: a broadcast key
    /// reaches vim in application-cursor mode as vim expects it, and a
    /// pane that pushed kitty flags gets CSI u while its neighbour does not.
    fn encode_key_event_for(
        &self,
        event: &KeyEvent,
        released: bool,
        mode: TermMode,
    ) -> Option<Vec<u8>> {
        use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
        let unmod = event.key_without_modifiers();
        self.encode_routed(
            &keyroute::RoutedKey::from_event(event, &unmod),
            released,
            mode,
        )
    }

    /// `type_key` and `BAYAN_TAP` share this. The tap builds a `RoutedKey`
    /// because winit 0.30 keeps `KeyEvent`'s platform fields private.
    fn encode_routed(
        &self,
        key: &keyroute::RoutedKey<'_>,
        released: bool,
        mode: TermMode,
    ) -> Option<Vec<u8>> {
        use winit::keyboard::PhysicalKey;
        let m = self.modifiers;
        let physical = match key.physical {
            PhysicalKey::Code(code) => Some(code),
            _ => None,
        };
        keys::encode_input(&keys::EncodeInput {
            key: key.logical,
            unmod: key.unmod,
            physical,
            location: key.location,
            text: key.text,
            shift: m.shift_key(),
            alt: m.alt_key(),
            ctrl: m.control_key(),
            super_key: m.super_key(),
            repeat: key.repeat,
            released,
            mode: keys::mode_for_keys(mode, self.config.kitty_protocol_on()),
            physical_letter: key_letter_of(key.physical, key.logical),
            base_layout_fallback: self.config.kitty_base_layout_fallback_on(),
        })
    }

    /// Claude mode: auto = a full-screen TUI is active AND the command that
    /// started it is Claude itself (vim/less emit logical Arabic — never
    /// reverse those). Ctrl+F2 overrides manually.
    ///
    /// Explicit BDSM (`CSI 8 l`), when `bidi.honor_bdsm` is set, wins over
    /// both: the application already ordered the text, so this pane does
    /// not reorder.
    fn claude_active(&self) -> bool {
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        let Some(pane) = tab.panes.get(tab.focused) else {
            return false;
        };
        self.pane_claude(pane)
    }

    /// Claude restoration for one pane. Term lock, then meta, never both:
    /// the same order as every other pane read. Input paths call this
    /// between frames, so it reads live state; the redraw's reader path
    /// runs the same policy over the frame photograph.
    fn pane_claude(&self, pane: &Pane) -> bool {
        let f = pane.session.claude_facts();
        self.claude_from_facts(
            &f.bidi,
            f.running,
            f.claude,
            f.bidi_reorder,
            f.tracked_alt,
            f.term_alt,
        )
    }

    /// The Claude-restoration policy over one pane's facts — one
    /// implementation for the live query and the frame photograph alike.
    fn claude_from_facts(
        &self,
        bidi_state: &bidi_ctl::BidiState,
        running: bool,
        claude: bool,
        pane_mode: Option<bidi_ctl::BidiReorder>,
        tracked_alt: bool,
        term_alt: bool,
    ) -> bool {
        // Idle explicit mode (a command that forgot to reset) must not
        // suppress restoration at the prompt. A live explicit mode still does.
        // The pane's BiDi mode (off / alt screen) is the same kind of gate.
        // `alt_off` also counts ?47 and ?1047, which do not set the term bit.
        let mode = pane_mode.unwrap_or_else(|| self.config.bidi_mode());
        let alt = mode.effective_alt(term_alt, tracked_alt);
        let (reorder, _) = bidi_state.presentation(mode, self.config.honor_bdsm(), running, alt);
        if !reorder {
            return false;
        }
        if !self.auto_follow {
            return self.claude_manual;
        }
        claude
    }

    /// Pixel offset of one pane. Zero on the alt screen and when smooth
    /// scroll is off, so those paths stay on `cell_at`'s rows.
    fn pane_offset_px(&self, pane_id: u64, cell_h: f32) -> i32 {
        if !self.config.smooth_scroll_on() || self.mode_of(pane_id).contains(TermMode::ALT_SCREEN) {
            return 0;
        }
        let sub = self.smooth.get(&pane_id).map(|s| s.subline).unwrap_or(0.0);
        scroll::offset_px(sub, cell_h)
    }

    /// Viewport row under a pane-local y, including `-1` for the history
    /// line a smooth scroll has pulled into the pane.
    fn signed_row(&self, pane_id: u64, local_y: f64, cell_h: f64, rows: usize) -> i32 {
        scroll::locate_row(
            local_y,
            cell_h,
            self.pane_offset_px(pane_id, cell_h as f32) as f64,
            rows,
        )
    }

    fn close_message(&self, target: CloseTarget) -> String {
        match target {
            CloseTarget::Pane(ti, pi) => {
                let cmd = chrome_text(&self.running_command(ti, pi).unwrap_or_default());
                screen_reader::close_pane_message(&cmd)
            }
            CloseTarget::Tab(ti) => {
                let n = self
                    .tabs
                    .get(ti)
                    .map(|t| t.panes.iter().filter(|p| p.running().is_some()).count())
                    .unwrap_or(0);
                screen_reader::close_count_message(n, true)
            }
            CloseTarget::Beside { keep, after } => {
                screen_reader::close_beside_message(self.running_beside(keep, after))
            }
            CloseTarget::Window => screen_reader::close_count_message(self.running_count(), false),
        }
    }

    /// Push a full tree when a client is connected and the stamp changed.
    /// Before the first client this returns without taking the terminal
    /// lock. Afterwards an unchanged frame does not build, and a burst is
    /// at most one build per [`screen_reader::TREE_MIN_MS`], with the last stamp
    /// delivered on [`Self::reader_tree_at`].
    fn publish_reader(&mut self) {
        if !self.reader_seen_client || self.reader.is_none() {
            return;
        }
        let now_ms = self.reader_origin.elapsed().as_millis() as u64;
        let announce_due = self.reader_deadline.is_some_and(|t| Instant::now() >= t);
        let fp = self.reader_fp();
        let pace = self.reader_pace.consider(fp, now_ms);
        let build = pace.publish || announce_due;
        if build && !pace.publish {
            self.reader_pace.note_published(fp, now_ms);
        }
        if build {
            let Some(mut adapter) = self.reader.take() else {
                return;
            };
            adapter.update_if_active(|| self.reader_update(now_ms));
            self.reader = Some(adapter);
            self.reader_tree_at = None;
        } else {
            self.reader_tree_at = pace
                .wake_ms
                .map(|ms| self.reader_origin + std::time::Duration::from_millis(ms));
        }
    }

    /// Cursor, selection, focus, tabs, palette, and card. Not the cells.
    fn reader_fp(&self) -> u64 {
        let mut h = screen_reader::stamp_mix(self.reader_gen, self.active as u64);
        h = screen_reader::stamp_mix(h, u64::from(lang::rtl()));
        let (vis, _) = self.visible_tabs();
        for i in vis {
            h = screen_reader::stamp_str(h, &self.tabs[i].label());
            h = screen_reader::stamp_mix(h, u64::from(i == self.active));
        }
        if let Some(tab) = self.tabs.get(self.active) {
            h = screen_reader::stamp_mix(h, tab.focused as u64);
            for pane in &tab.panes {
                h = screen_reader::stamp_mix(h, screen_reader::pane_stamp(&pane.frame));
            }
        }
        h = match &self.palette {
            None => screen_reader::stamp_mix(h, 0),
            Some(p) => {
                let mut h = screen_reader::stamp_mix(h, 1);
                h = screen_reader::stamp_mix(h, p.sel as u64);
                h = screen_reader::stamp_mix(h, p.chain().count() as u64);
                h = screen_reader::stamp_mix(h, u64::from(p.mode.menu_anchor().is_some()));
                h = screen_reader::stamp_mix(h, u64::from(p.mode.is_shell_menu()));
                h = screen_reader::stamp_mix(h, palette_tab(p.mode).map_or(0, |i| i as u64 + 1));
                h = screen_reader::stamp_str(h, &p.query);
                screen_reader::stamp_mix(h, p.extras.len() as u64)
            }
        };
        h = match self.pending_close {
            None => screen_reader::stamp_mix(h, 0),
            Some(CloseTarget::Pane(ti, pi)) => {
                let h = screen_reader::stamp_mix(h, 1);
                let h = screen_reader::stamp_mix(h, ti as u64);
                screen_reader::stamp_mix(h, pi as u64)
            }
            Some(CloseTarget::Tab(ti)) => {
                let h = screen_reader::stamp_mix(h, 2);
                screen_reader::stamp_mix(h, ti as u64)
            }
            Some(CloseTarget::Window) => screen_reader::stamp_mix(h, 3),
            Some(CloseTarget::Beside { keep, after }) => {
                let h = screen_reader::stamp_mix(h, 4 + u64::from(after));
                screen_reader::stamp_mix(h, keep)
            }
        };
        if let Some(block) = &self.blocked_link {
            h = screen_reader::stamp_str(h, &block.reason);
            h = screen_reader::stamp_str(h, &block.shown);
            h = screen_reader::stamp_mix(h, u64::from(block.confirm.is_some()));
        } else {
            h = screen_reader::stamp_mix(h, 0);
        }
        if let Some(paste) = &self.pending_paste {
            h = screen_reader::stamp_mix(h, paste.lines as u64);
            h = screen_reader::stamp_mix(h, paste.chars as u64);
            h = screen_reader::stamp_str(h, &paste.reason);
        }
        if let Some(card) = self.asks.card().filter(|_| self.ask_visible()) {
            h = screen_reader::stamp_str(h, &card.title());
            h = screen_reader::stamp_str(h, &card.text().0);
        }
        if let Some(side) = self.reader_side() {
            h = screen_reader::stamp_str(h, &side.name);
            h = screen_reader::stamp_mix(h, side.count as u64);
            h = screen_reader::stamp_mix(h, side.selected.map_or(0, |at| at as u64 + 1));
            for (index, name, depth, open) in &side.rows {
                h = screen_reader::stamp_mix(h, *index as u64);
                h = screen_reader::stamp_str(h, name);
                h = screen_reader::stamp_mix(h, *depth as u64);
                h = screen_reader::stamp_mix(h, open.map_or(2, u64::from));
            }
        }
        if let Some(card) = self.reader_card() {
            h = screen_reader::stamp_str(h, &card.name);
            h = screen_reader::stamp_str(h, &card.body);
        }
        h
    }

    fn bump_reader(&mut self) {
        self.reader_gen = self.reader_gen.wrapping_add(1);
    }

    fn reader_update(&mut self, now_ms: u64) -> accesskit::TreeUpdate {
        let view = self.reader_view(now_ms);
        self.reader_deadline = self
            .reader_gate
            .flush_at_ms()
            .map(|ms| self.reader_origin + std::time::Duration::from_millis(ms));
        screen_reader::build_tree(&view)
    }

    fn reader_view(&mut self, now_ms: u64) -> screen_reader::View {
        let (vis, _) = self.visible_tabs();
        let tabs: Vec<screen_reader::TabItem> = vis
            .iter()
            .map(|&i| screen_reader::TabItem {
                index: i,
                name: self.tabs[i].label(),
                selected: i == self.active,
            })
            .collect();
        let active = self.active;
        let focused = self.tabs.get(active).map(|t| t.focused).unwrap_or(0);
        let mut bodies = Vec::new();
        let mut focused_lines = Vec::new();
        let mut focused_id = None;
        let mut finished = None;
        let mut running = String::new();
        // Magnifier: the focused caret's box. The renderer records it in
        // physical pixels (ime_spot); accesskit bounds are logical window
        // pixels, so divide by the window scale factor.
        let caret_bounds = self
            .renderer
            .as_ref()
            .and_then(|r| r.ime_spot)
            .map(|(x, y, w, h)| {
                let s = self
                    .window
                    .as_ref()
                    .map(|w| w.scale_factor() as f32)
                    .filter(|s| *s > 0.0)
                    .unwrap_or(1.0);
                (
                    (x as f32 / s).round() as i32,
                    (y as f32 / s).round() as i32,
                    (w as f32 / s).round() as i32,
                    (h as f32 / s).round() as i32,
                )
            });
        if let Some(tab) = self.tabs.get(active) {
            let count = tab.panes.len();
            for (pi, pane) in tab.panes.iter().enumerate() {
                let claude = self.claude_from_facts(
                    &pane.frame.bidi,
                    !pane.frame.running_cmd.is_empty(),
                    pane.frame.claude,
                    pane.frame.bidi_reorder,
                    pane.frame.tracked_alt,
                    pane.frame.alt_screen,
                );
                // The photograph was taken at the top of this redraw; BiDi
                // restoration and node building read it without locks.
                // A reader must not stall the PTY.
                let raw = screen_reader::copy_pane(&pane.frame);
                let text = screen_reader::pane_text(raw, claude);
                if pi == focused {
                    focused_id = Some(pane.id);
                    focused_lines = text.lines.iter().map(|line| line.text.clone()).collect();
                    running = pane.frame.running_cmd.clone();
                    finished = pane.frame.last_finished;
                }
                bodies.push(screen_reader::PaneItem {
                    index: pi,
                    name: screen_reader::pane_name(pi, count),
                    text,
                    caret_bounds: if pi == focused { caret_bounds } else { None },
                });
            }
        }
        if focused_id != self.reader_pane {
            self.reader_gate.reset();
            self.reader_pane = focused_id;
            self.reader_mark = None;
            self.reader_mark_ready = false;
            self.reader_cmd.clear();
            self.reader_bodies.clear();
        }
        if !running.is_empty() {
            self.reader_cmd = running;
        }
        if let Some((number, exit)) = finished {
            if self.reader_mark != Some(number) {
                let announce = self.reader_mark_ready;
                self.reader_mark = Some(number);
                if announce {
                    self.reader_gate
                        .command_finished(exit, &self.reader_cmd, now_ms);
                }
            }
        }
        self.reader_mark_ready = true;
        let update = self.reader_gate.push(&focused_lines, now_ms);
        // A selection is the user's, not the flood's: show it immediately.
        let selecting = bodies.iter().any(|pane| pane.text.selection.is_some());
        let panes =
            if selecting || update.refresh_document || self.reader_bodies.len() != bodies.len() {
                self.reader_bodies = bodies;
                self.reader_bodies.clone()
            } else {
                self.reader_bodies.clone()
            };
        if let Some(live) = update.live.clone() {
            let on_screen = self
                .reader_live
                .as_deref()
                .unwrap_or(screen_reader::live_name());
            self.reader_live = Some(screen_reader::live_label(on_screen, live));
        }
        let palette = self.palette.as_ref().map(|p| {
            let menu = p.mode.menu_anchor().is_some();
            let rows = self.palette_rows(&p.query);
            screen_reader::PaletteItem {
                name: match (menu, palette_tab(p.mode)) {
                    (true, _) => screen_reader::menu_name().to_string(),
                    (_, None) => screen_reader::palette_name().to_string(),
                    (_, Some(_)) => {
                        let tab = palette_tab_label(p.mode);
                        format!("{}, {tab}", screen_reader::palette_name())
                    }
                },
                query: p.query.clone(),
                selected: chosen_row(&rows, p.sel),
                rows: rows.into_iter().map(|(_, label)| label).collect(),
                menu,
            }
        });
        let dialog = self.reader_dialog();
        let side = self.reader_side();
        screen_reader::View {
            tabs,
            active_tab: active,
            panes,
            focused_pane: focused,
            live: self
                .reader_live
                .clone()
                .unwrap_or_else(|| screen_reader::live_name().to_string()),
            side,
            palette,
            dialog,
        }
    }

    fn reader_dialog(&self) -> Option<screen_reader::DialogItem> {
        if let Some(target) = self.pending_close {
            let name = self.close_message(target);
            return Some(screen_reader::DialogItem {
                body: name.clone(),
                name,
            });
        }
        if let Some(card) = self.asks.card().filter(|_| self.ask_visible()) {
            let (line, below) = card.text();
            let mut body = vec![line];
            if matches!(card.kind, askpass::Kind::NewHost(_)) {
                body.extend(below);
            }
            body.push(
                tr(
                    "Enter تأكيد   ·   Esc إلغاء",
                    "Enter confirm   ·   Esc cancel",
                )
                .into(),
            );
            return Some(screen_reader::DialogItem {
                name: card.title(),
                body: body.join("\n"),
            });
        }
        if let Some(block) = &self.blocked_link {
            if block.is_app_error {
                return Some(screen_reader::DialogItem {
                    name: block.reason.clone(),
                    body: block.shown.clone(),
                });
            }
            let name = format!(
                "{} — {}",
                link::card_title_prefix(block.confirm.is_some()),
                block.reason
            );
            let (ar, en) = link::card_key_lines(block.confirm.is_some());
            return Some(screen_reader::DialogItem {
                name,
                body: format!("{}\n{ar}\n{en}", block.shown)
                    .trim_end()
                    .to_string(),
            });
        }
        let Some(paste) = self.pending_paste.as_ref() else {
            return self.reader_card();
        };
        let preview = card_preview(paste.kind, &paste.text);
        let shown = preview.first().map(String::as_str).unwrap_or("");
        Some(screen_reader::DialogItem {
            name: (paste.kind.heading())
                .unwrap_or_else(screen_reader::paste_dialog_name)
                .to_string(),
            body: format!("{}\n{shown}", paste.reason),
        })
    }

    /// The settings, the shortcuts editor and the cockpit, as what the
    /// keyboard is on in them. It is the dialog's name, which is what a
    /// reader says again when it changes.
    fn reader_card(&self) -> Option<screen_reader::DialogItem> {
        let card = |on: String, card: &str| {
            let on = on.trim().trim_end_matches(':').to_string();
            let name = if on.is_empty() { card.to_string() } else { on };
            Some(screen_reader::DialogItem {
                name,
                body: card.to_string(),
            })
        };
        if let Some(st) = &self.shortcuts {
            let title = tr("الاختصارات", "Shortcuts");
            if let Some(flash) = &st.flash {
                return card(flash.clone(), title);
            }
            if st.capturing {
                let ask = tr("اضغط الاختصار الجديد…", "Press the new shortcut…");
                return card(ask.to_string(), title);
            }
            let row = self.keymap.get(st.sel);
            let row = row.map(|(a, c)| format!("{}: {}", a.label(), c.display()));
            return card(row.unwrap_or_default(), title);
        }
        if self.settings.is_some() {
            let title = keybinds::Action::Settings.label();
            if let Some((kind, query, sel, _)) = &self.settings_menu {
                let item = self.settings_menu_items(*kind, query).into_iter().nth(*sel);
                return card(item.unwrap_or_default(), title);
            }
            if self.settings_focus.is_none() && !self.settings_query.is_empty() {
                return card(self.settings_query.clone(), title);
            }
            let page = self.renderer.as_ref().map_or(0, |r| r.settings_page);
            let spot = self.settings_focus.unwrap_or(Spot::Page(page));
            let on = render::settings::spoken(spot, |row| self.setting_value(row));
            return card(on, title);
        }
        if self.cockpit {
            let entry = self.cockpit_entries().into_iter().nth(self.cockpit_sel)?;
            let on = format!("{}: {}", entry.title, entry.status);
            return card(on, keybinds::Action::Cockpit.label());
        }
        None
    }

    /// Pixel position -> (pane index, viewport row, col, cell side).
    /// None inside the tab bar, the padding, or a divider gap.
    fn pane_cell_at(&self, pos: PhysicalPosition<f64>) -> Option<(usize, i32, usize, Side)> {
        let r = self.renderer.as_ref()?;
        let rects = self.pane_rects();
        let hit = mouse::cell_at(pos.x, pos.y, &rects, r.cell_w as f64, r.cell_h as f64)?;
        let rect = rects.get(hit.pane).copied()?;
        let rows = ((rect.3 as f64 / r.cell_h as f64).floor() as usize).max(1);
        let pane_id = self.tabs.get(self.active)?.panes.get(hit.pane)?.id;
        let row = self.signed_row(pane_id, pos.y - rect.1 as f64, r.cell_h as f64, rows);
        let geom_row = if row < 0 {
            scroll::PEEK_ROW
        } else {
            row as usize
        };
        if let Some((source_row, col, side)) = r.flow_hit(rect, geom_row, pos.x) {
            return Some((hit.pane, source_row as i32, col, side));
        }
        if let Some((col, side)) = r.shaped_selection_hit(rect, geom_row, pos.x) {
            return Some((hit.pane, row, col, side));
        }
        let side = if hit.left { Side::Left } else { Side::Right };
        Some((hit.pane, row, hit.col, side))
    }

    fn mode_of(&self, id: u64) -> TermMode {
        let Some((ti, pi)) = self.find_pane(id) else {
            return TermMode::empty();
        };
        self.tabs[ti].panes[pi].session.mode_flags()
    }

    fn write_pane(&mut self, id: u64, bytes: &[u8]) {
        let Some((ti, pi)) = self.find_pane(id) else {
            return;
        };
        self.tabs[ti].panes[pi].session.write(bytes);
    }

    fn mods_now(&self) -> mouse::Mods {
        mouse::Mods {
            shift: self.modifiers.shift_key(),
            alt: self.modifiers.alt_key(),
            ctrl: self.modifiers.control_key(),
        }
    }

    fn emit_mouse(&mut self, outs: impl IntoIterator<Item = mouse::Out>) {
        for out in outs {
            self.write_pane(out.pane, &out.bytes);
        }
    }

    /// `Window::has_focus`, not the `focused` flag. That flag tracks
    /// Focused events and, on the security branch, starts false — CSI I
    /// at startup has to follow the window itself.
    fn window_focused(&self) -> bool {
        self.window.as_ref().is_some_and(|w| w.has_focus())
    }

    fn focus_reporting(&self, id: u64) -> bool {
        self.mode_of(id).contains(TermMode::FOCUS_IN_OUT)
    }

    /// CSI I / CSI O when the focused pane, or the window, changes. A
    /// program that just enabled 1004 hears the current state on the next
    /// wakeup — xterm sends it as the mode turns on, and the chunk that
    /// carried the mode is what wakes us.
    ///
    /// `focused` is the `Focused` event when one just arrived. Other
    /// callers pass `None`, and the window's `has_focus` answers, so a
    /// window that is already focused at startup still sends CSI I.
    /// The event is not checked again against the window: `has_focus`
    /// can stay true for a moment after `Focused(false)` and would
    /// swallow CSI O.
    fn sync_focus(&mut self, focused: Option<bool>) {
        let window_focused = focused.unwrap_or_else(|| self.window_focused());
        let focused_pane = if window_focused {
            self.tabs
                .get(self.active)
                .and_then(|t| t.panes.get(t.focused).map(|p| p.id))
        } else {
            None
        };
        let old = self.mouse.focus_sent();
        let old_reports = old.is_some_and(|id| self.focus_reporting(id));
        let new_reports = focused_pane.is_some_and(|id| self.focus_reporting(id));
        let outs = self
            .mouse
            .apply_focus(window_focused, focused_pane, new_reports, old_reports);
        self.emit_mouse(outs);
    }

    /// Release a reported button if the program is still tracking, then
    /// drop the grab and the local selection drag. Focus loss, a tab
    /// switch, a new tab, and a pane close all go through here —
    /// otherwise the button stays down in vim after Alt+Tab.
    fn abandon_mouse(&mut self) {
        let proto = self
            .mouse
            .grabbed_pane()
            .map(|id| mouse::Proto::from_mode(self.mode_of(id)))
            .unwrap_or_default();
        let mods = self.mods_now();
        let outs = self.mouse.abandon(proto, mods);
        self.emit_mouse(outs);
        self.clear_link_hover();
        self.cancel_tab_drag();
        self.cancel_pane_swap();
        self.side.dragging = false;
    }

    fn focus_pane_at(&mut self, pi: usize) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        if pi < t.panes.len() && t.focused != pi {
            t.focused = pi;
            self.request_redraw();
            // #24: the title follows the focused pane (command/shell modes
            // especially; Dir refreshes to its folder).
            self.refresh_tab_title(self.active);
        }
    }

    /// #24: recompute a tab's title from the configured mode and its focused
    /// pane. Dir keeps the current title until a cwd is known.
    fn refresh_tab_title(&mut self, ti: usize) {
        let mode = self.config.tab_title_mode();
        let Some(t) = self.tabs.get(ti) else {
            return;
        };
        let pane = t.panes.get(t.focused);
        let title = match mode {
            config::TabTitleMode::Command => pane.map(|p| p.command.clone()),
            config::TabTitleMode::Shell => pane.map(|p| shell_program_name(&p.command)),
            config::TabTitleMode::Dir => pane
                .and_then(|p| p.session.spawn_cwd())
                .map(|c| c.rsplit(['\\', '/']).next().unwrap_or(&c).to_string()),
        };
        if let Some(title) = title {
            if let Some(t) = self.tabs.get_mut(ti) {
                t.title = title;
            }
        }
    }

    /// Viewport cell under `pos`, with a bidi row's column mapped back to
    /// the grid cell the program stored. `row` is the offset-aware viewport
    /// row (`-1` is the history line above the screen). `hit` still names
    /// the pane and the unshifted column.
    fn finish_locate(
        &mut self,
        hit: mouse::CellHit,
        row: i32,
        pos: PhysicalPosition<f64>,
        rects: &[render::Rect],
    ) -> Option<(u64, i32, usize)> {
        // copy what the locks need, then drop the pane borrow so the term
        // lock below can re-borrow the tab
        let (pane_id, f) = {
            let pane = self.tabs.get(self.active)?.panes.get(hit.pane)?;
            (pane.id, pane.session.claude_facts())
        };
        let (auto, manual) = (self.auto_follow, self.claude_manual);
        let honor = self.config.honor_bdsm();
        let mode = f.bidi_reorder.unwrap_or_else(|| self.config.bidi_mode());
        let geom_row = if row < 0 {
            scroll::PEEK_ROW
        } else {
            row as usize
        };
        if let Some(rect) = rects.get(hit.pane) {
            if let Some(r) = self.renderer.as_mut() {
                r.warm_row_ink(*rect, geom_row);
                if let Some((source_row, col, _)) = r.flow_hit(*rect, geom_row, pos.x) {
                    return Some((pane_id, source_row as i32, col));
                }
            }
        }
        if row < 0 {
            let snap = self.tabs[self.active].panes[hit.pane]
                .session
                .peek_row_snapshot(row, mode, &f);
            let (cols, alt, cells) = (snap.cols, snap.alt, snap.cells);
            // Same gate as a fully visible row: explicit BDSM (`CSI 8 l`),
            // and the `off` and `alt_off` modes, do not reorder, so the
            // column is the grid's.
            let (reorder, use_stamps) = f.bidi.presentation(mode, honor, f.running, alt);
            let abs = bidi_ctl::peek_line_abs(f.evicted, snap.history, snap.offset);
            let mut claude = reorder && if !auto { manual } else { f.claude };
            if !alt && auto {
                claude &= f.claude_from_abs.is_none_or(|start| abs >= start);
            }
            // The painter's direction for this row: its SCP stamp, else
            // its own first strong letter.
            let stamped = if use_stamps {
                f.bidi.direction_at(abs)
            } else {
                bidi_ctl::ParagraphDir::Default
            };
            let dir = if stamped == bidi_ctl::ParagraphDir::Default {
                render::snap_paragraph_dir(&cells)
            } else {
                stamped
            };
            // Same split as draw_pane (`render::tui_path`): TUI fields and
            // the alternate screen are not flush-right.
            let align_edge = reorder && !alt && !render::snap_tui_path(claude, alt, &cells);
            let shaped = rects.get(hit.pane).and_then(|rect| {
                self.renderer
                    .as_mut()
                    .and_then(|r| {
                        r.warm_row_ink(*rect, geom_row);
                        r.hit_cell(*rect, geom_row, pos.x)
                    })
                    .map(|h| h.0)
            });
            let shaped = shaped.or_else(|| {
                if !reorder || !cells.iter().any(|c| render::is_rtl(c.c)) {
                    return None;
                }
                let rect = rects.get(hit.pane).copied().unwrap_or((0, 0, 1, 1));
                let x = (pos.x - rect.0 as f64) as f32;
                self.renderer.as_mut().and_then(|r| {
                    r.logical_column_for(&cells, x, rect.2, claude, dir, cols, align_edge)
                })
            });
            let col = scroll::history_click_column(reorder, shaped, hit.col.min(cols - 1));
            return Some((pane_id, row, col.min(cols - 1)));
        }
        let (cols, row, cells, claude, vis, reorder, dir, align_edge, bidi_row) = {
            let snap = self.tabs[self.active].panes[hit.pane]
                .session
                .visible_row_snapshot(row, mode, honor, &f);
            // Explicit BDSM draws Arabic on the grid, so the click column
            // is x / cell_w. Implicit mode uses the same plan as the painter,
            // SCP mark included. Neither applies once the command has ended
            // and the pane is back on the primary screen. `off` and
            // `alt_off` on the alternate screen take the grid path too.
            let mut claude = snap.reorder && if !auto { manual } else { f.claude };
            if !snap.alt && auto {
                let abs = bidi_ctl::viewport_line_abs(
                    f.evicted,
                    snap.history,
                    snap.offset,
                    snap.row as u64,
                );
                claude &= f.claude_from_abs.is_none_or(|start| abs >= start);
            }
            // Same split as draw_pane (`render::tui_path`): TUI fields and
            // the alternate screen are not flush-right, so a click must not
            // assume they are.
            let align_edge =
                snap.reorder && !snap.alt && !render::snap_tui_path(claude, snap.alt, &snap.cells);
            (
                snap.cols,
                snap.row,
                snap.cells,
                claude,
                hit.col.min(snap.cols - 1),
                snap.reorder,
                snap.dir,
                align_edge,
                snap.bidi_row,
            )
        };
        let mapped = rects
            .get(hit.pane)
            .and_then(|rect| {
                self.renderer.as_mut().and_then(|r| {
                    // Ink for the row is measured here, on the click, not
                    // while the frame was painted.
                    r.warm_row_ink(*rect, row as usize);
                    r.hit_cell(*rect, row as usize, pos.x)
                })
            })
            .map(|h| h.0);
        let col = if let Some(col) = mapped {
            col
        } else if reorder && bidi_row {
            let rect = rects.get(hit.pane).copied().unwrap_or((0, 0, 1, 1));
            let x = (pos.x - rect.0 as f64) as f32;
            self.renderer
                .as_mut()
                .and_then(|r| {
                    r.logical_column_for(&cells, x, rect.2, claude, dir, cols, align_edge)
                })
                .unwrap_or(vis)
        } else {
            vis
        };
        Some((pane_id, row, col.min(cols - 1)))
    }

    /// The cell under the pointer, or None when it isn't over a pane.
    /// The row is offset-aware and may be `-1`.
    fn locate(&mut self, pos: PhysicalPosition<f64>) -> Option<(usize, u64, i32, usize)> {
        let rects = self.pane_rects();
        let (cw, ch) = {
            let r = self.renderer.as_ref()?;
            (r.cell_w as f64, r.cell_h as f64)
        };
        let hit = mouse::cell_at(pos.x, pos.y, &rects, cw, ch)?;
        let pane = hit.pane;
        let rect = *rects.get(pane)?;
        let rows = ((rect.3 as f64 / ch).floor() as usize).max(1);
        let pane_id = self.tabs.get(self.active)?.panes.get(pane)?.id;
        let row = self.signed_row(pane_id, pos.y - rect.1 as f64, ch, rows);
        let (id, row, col) = self.finish_locate(hit, row, pos, &rects)?;
        Some((pane, id, row, col))
    }

    /// Same mapping, but clamped into `pane_id`'s rect so a drag that
    /// leaves the pane still reports a cell of that pane.
    fn cell_in_pane_clamped(
        &mut self,
        pane_id: u64,
        pos: PhysicalPosition<f64>,
    ) -> Option<(i32, usize)> {
        let (ti, pi) = self.find_pane(pane_id)?;
        if ti != self.active {
            return None;
        }
        let rects = self.pane_rects();
        let rect = *rects.get(pi)?;
        let (x, y, w, h) = rect;
        if w <= 0 || h <= 0 {
            return None;
        }
        let (cw, ch) = {
            let r = self.renderer.as_ref()?;
            (r.cell_w as f64, r.cell_h as f64)
        };
        let cx = pos.x.clamp(x as f64, (x + w - 1) as f64);
        let cy = pos.y.clamp(y as f64, (y + h - 1) as f64);
        let hit = mouse::cell_at(cx, cy, &[rect], cw, ch)?;
        // cell_at's pane index is 0 for the one-rect slice; the real index
        // is `pi`, which finish_locate uses to read the grid.
        let hit = mouse::CellHit { pane: pi, ..hit };
        let rows = ((h as f64 / ch).floor() as usize).max(1);
        let row = self.signed_row(pane_id, cy - y as f64, ch, rows);
        let (_, row, col) = self.finish_locate(hit, row, PhysicalPosition::new(cx, cy), &rects)?;
        Some((row, col))
    }

    /// A confirm card is up: the paste/drop/plugin card or the link card.
    pub(crate) fn card_open(&self) -> bool {
        self.pending_paste.is_some() || self.blocked_link.is_some() || self.ask_visible()
    }

    fn overlay_blocks_mouse(&self) -> bool {
        self.shortcuts.is_some()
            || self.settings.is_some()
            || self.cockpit
            || self.palette.is_some()
            || self.posh.is_some()
            || self.pending_close.is_some()
            // PendingPaste is the confirm card. The refused-link card is the
            // same kind of overlay: a Ctrl+click under either must not open.
            || self.pending_paste.is_some()
            || self.blocked_link.is_some()
            || self.asks.card().is_some()
            || self.hints.is_some()
    }

    /// See [`tooltip::covered`].
    pub(crate) fn tip_covered(&self) -> bool {
        tooltip::covered(
            self.overlay_blocks_mouse(),
            self.settings.is_some(),
            self.settings_menu.is_some(),
        )
    }

    fn clear_link_hover(&mut self) {
        if self.link_hover.take().is_some() {
            self.request_redraw();
        }
    }

    /// Working directory for a relative file link. OSC 9;9 fills it today;
    /// OSC 7 (PR5) writes the same field and this is the only reader.
    fn pane_link_cwd(&self, id: u64) -> Option<String> {
        let (ti, pi) = self.find_pane(id)?;
        let raw = self.tabs[ti].panes[pi].session.cwd();
        link::cwd_hook(raw.as_deref())
    }

    fn links_on(&mut self, id: u64, row: i32) -> Vec<link::LinkSpan> {
        let key = if row < 0 {
            scroll::PEEK_ROW
        } else {
            row as usize
        };
        if let Some(spans) = self.link_cache.get(id, key) {
            return spans;
        }
        let Some((ti, pi)) = self.find_pane(id) else {
            return Vec::new();
        };
        let spans = self.tabs[ti].panes[pi].session.viewport_links(row);
        self.link_cache.insert(id, key, spans.clone());
        spans
    }

    fn invalidate_focused_links(&mut self) {
        if let Some(id) = self.focused_pane_id() {
            self.link_cache.invalidate_pane(id);
        }
        // M44: the chips' spans are only valid while the link cache is.
        self.cancel_hints();
    }

    fn focused_pane_id(&self) -> Option<u64> {
        let t = self.tabs.get(self.active)?;
        Some(t.panes.get(t.focused)?.id)
    }

    /// Recompute the hover from `pos`. Returns the logical cell so mouse
    /// motion can be reported without a second hit-test. `None` when the
    /// pointer is not over a pane.
    fn refresh_link_hover(&mut self, pos: PhysicalPosition<f64>) -> Option<(u64, i32, usize)> {
        if self.overlay_blocks_mouse() {
            self.clear_link_hover();
            return None;
        }
        let Some((pane, id, row, col)) = self.locate(pos) else {
            self.clear_link_hover();
            return None;
        };
        let _ = pane;
        let spans = self.links_on(id, row);
        if let Some(span) = spans.into_iter().find(|s| s.contains(col)) {
            let cwd = self.pane_link_cwd(id);
            let next = LinkHover {
                pane_id: id,
                row,
                start_col: span.start_col,
                end_col: span.end_col,
                target: span.tooltip(cwd.as_deref()),
            };
            if self.link_hover.as_ref() != Some(&next) {
                self.link_hover = Some(next);
                self.request_redraw();
            }
        } else {
            self.clear_link_hover();
        }
        Some((id, row, col))
    }

    /// Ctrl+click. True when the cell is a link, whether or not it opened:
    /// the program does not also hear the click, and it does not start a
    /// selection. A refused target raises the card instead.
    fn activate_link_at(&mut self, pos: PhysicalPosition<f64>) -> bool {
        if self.overlay_blocks_mouse() {
            return false;
        }
        let Some((pane, id, row, col)) = self.locate(pos) else {
            return false;
        };
        let spans = self.links_on(id, row);
        let Some(span) = spans.into_iter().find(|s| s.contains(col)) else {
            return false;
        };
        self.focus_pane_at(pane);
        self.sync_focus(None);
        let cwd = self.pane_link_cwd(id);
        // `exists` and `find_code_exe` run on the link thread. A disconnected
        // network drive must not stall this handler.
        match span.activate(
            cwd.as_deref(),
            elevate::configured_editor(self.elevated, self.config.editor.as_deref()),
        ) {
            action @ (link::Action::Browse(_)
            | link::Action::OpenPath(_)
            | link::Action::Reveal(_)
            | link::Action::Edit { .. }
            | link::Action::EditDefault { .. }) => self.spawn_link_open(action),
            link::Action::Confirm { uri, host } => {
                self.blocked_link = Some(BlockedLink {
                    reason: link::host_confirm().to_string(),
                    shown: link::confirm_card_shown(&host, &uri),
                    confirm: Some(link::confirm_open_from_uri(&uri)),
                    is_app_error: false,
                });
                self.clear_link_hover();
                self.request_redraw();
            }
            link::Action::Refuse { reason, shown } => self.refuse_link(reason, &shown),
        }
        true
    }

    /// Browser, association-open, editor, and explorer. A network path must
    /// not stall the window, so the call happens on `bayan-link`.
    fn spawn_link_open(&mut self, action: link::Action) {
        if !link::runs_off_ui_thread(&action) {
            return;
        }
        let shown = match &action {
            link::Action::Browse(s) | link::Action::OpenPath(s) | link::Action::Reveal(s) => {
                s.clone()
            }
            link::Action::Edit { argv, .. } => argv.join(" "),
            link::Action::EditDefault { path, line, col } => match col {
                Some(c) => format!("{path}:{line}:{c}"),
                None => format!("{path}:{line}"),
            },
            link::Action::Confirm { .. } | link::Action::Refuse { .. } => return,
        };
        let proxy = self.proxy.clone();
        let shown_for_fail = shown.clone();
        let elevated = self.elevated;
        let spawned = std::thread::Builder::new()
            .name("bayan-link".into())
            .spawn(move || {
                link::init_link_thread();
                let action = link::settle_live(action, elevated);
                if let link::Action::Confirm { uri, host } = &action {
                    if link::is_browser_uri(uri) {
                        if !link::perform_open(&link::Action::Browse(uri.clone())) {
                            let _ = proxy.send_event(UserEvent::LinkFailed {
                                reason: link::RefuseReason::Editor.label().to_string(),
                                shown: uri.clone(),
                            });
                        }
                    } else {
                        let _ = proxy.send_event(UserEvent::LinkConfirm { path: host.clone() });
                    }
                    return;
                }
                if let link::Action::Refuse { reason, shown } = &action {
                    let _ = proxy.send_event(UserEvent::LinkFailed {
                        reason: reason.label().to_string(),
                        shown: shown.clone(),
                    });
                    return;
                }
                if !link::perform_open(&action) {
                    let _ = proxy.send_event(UserEvent::LinkFailed {
                        reason: link::RefuseReason::Editor.label().to_string(),
                        shown: shown_for_fail,
                    });
                }
            });
        if spawned.is_err() {
            self.refuse_link(link::RefuseReason::Editor, &shown);
        }
    }

    /// Explorer `/select` for a reveal-only card. This does not call
    /// `settle`: an allowlisted extension would become an association open.
    fn spawn_reveal_only(&mut self, path: &str) {
        if self.elevated {
            self.refuse_link(link::RefuseReason::PrivilegedOpen, path);
            return;
        }
        let path = path.to_string();
        let proxy = self.proxy.clone();
        let owned = path.clone();
        let spawned = std::thread::Builder::new()
            .name("bayan-link".into())
            .spawn(move || {
                link::init_link_thread();
                if link::spawn_reveal(&owned).is_err() {
                    let _ = proxy.send_event(UserEvent::LinkFailed {
                        reason: link::RefuseReason::Editor.label().to_string(),
                        shown: owned,
                    });
                }
            });
        if spawned.is_err() {
            self.refuse_link(link::RefuseReason::Editor, &path);
        }
    }

    fn refuse_link(&mut self, reason: link::RefuseReason, shown: &str) {
        self.blocked_link = Some(BlockedLink {
            reason: reason.label().to_string(),
            shown: link::preview(shown, 160),
            confirm: None,
            is_app_error: false,
        });
        self.clear_link_hover();
        self.request_redraw();
    }

    /// Who owns this left click. The cell is the one [`Self::locate`]
    /// already mapped through `column_for_click`, which is the same cell
    /// [`mouse::Route::press`] would report. An overlay short-circuits
    /// before that: the link under a card is not opened.
    fn left_click_owner(&mut self) -> link::ClickOwner {
        let shift = self.modifiers.shift_key();
        let ctrl = self.modifiers.control_key();
        if self.overlay_blocks_mouse() {
            return link::click_owner(true, false, shift, ctrl, false);
        }
        let Some((_, id, row, col)) = self.locate(self.cursor_pos) else {
            return link::click_owner(false, false, shift, ctrl, false);
        };
        let tracking = mouse::Proto::from_mode(self.mode_of(id)).tracking();
        let on_link = self.links_on(id, row).iter().any(|s| s.contains(col));
        link::click_owner(false, tracking, shift, ctrl, on_link)
    }

    /// Who owns this right click, and the pane under the pointer, before
    /// `right_click` in config.json puts the menu in (`right_press`). `None`
    /// off the panes: the tab bar and the padding neither copy nor paste.
    fn right_click_owner(&mut self) -> Option<(usize, mouse::RightClick)> {
        let overlay = self.overlay_blocks_mouse();
        let (pane, id, _, _) = self.locate(self.cursor_pos)?;
        let tracking = mouse::Proto::from_mode(self.mode_of(id)).tracking();
        let shift = self.modifiers.shift_key();
        let sel = self.has_selection();
        let cos = self.config.copy_on_select_on();
        Some((pane, mouse::right_click(overlay, tracking, shift, sel, cos)))
    }

    /// Press in a tracking mode, and not Shift (Shift keeps the gesture
    /// for local selection). Focus moves first so the program sees CSI I
    /// before the click.
    fn try_report_press(&mut self, button: mouse::Btn) -> bool {
        if self.overlay_blocks_mouse() {
            return false;
        }
        let Some((pane, id, row, col)) = self.locate(self.cursor_pos) else {
            return false;
        };
        let Some(row) = scroll::screen_row(row) else {
            return false;
        };
        let proto = mouse::Proto::from_mode(self.mode_of(id));
        let cell = mouse::Cell { pane: id, row, col };
        let Some(bytes) = self.mouse.press(cell, button, proto, self.mods_now()) else {
            return false;
        };
        self.focus_pane_at(pane);
        self.sync_focus(None);
        if let Some(out) = bytes {
            self.write_pane(out.pane, &out.bytes);
        }
        if let Some((ti, pi)) = self.find_pane(id) {
            self.tabs[ti].panes[pi].session.clear_selection();
        }
        true
    }

    /// Release of a button we reported. True when the gesture was ours, so
    /// the selection path must not also copy. Tracking that turned off
    /// still consumes the button and writes nothing.
    fn release_mouse_report(&mut self, button: mouse::Btn) -> bool {
        let Some(pane_id) = self.mouse.grabbed_pane() else {
            return false;
        };
        let proto = mouse::Proto::from_mode(self.mode_of(pane_id));
        let cell = self
            .cell_in_pane_clamped(pane_id, self.cursor_pos)
            .and_then(|(row, col)| {
                scroll::screen_row(row).map(|row| mouse::Cell {
                    pane: pane_id,
                    row,
                    col,
                })
            });
        match self.mouse.release(button, cell, proto, self.mods_now()) {
            mouse::Take::Ignore => false,
            mouse::Take::Consumed(bytes) => {
                if let Some(out) = bytes {
                    self.write_pane(out.pane, &out.bytes);
                }
                true
            }
        }
    }

    fn report_drag(&mut self, pos: PhysicalPosition<f64>) {
        if self.overlay_blocks_mouse() {
            return;
        }
        let Some(pane_id) = self.mouse.grabbed_pane() else {
            return;
        };
        let proto = mouse::Proto::from_mode(self.mode_of(pane_id));
        let Some((row, col)) = self.cell_in_pane_clamped(pane_id, pos) else {
            return;
        };
        let Some(row) = scroll::screen_row(row) else {
            return;
        };
        let cell = mouse::Cell {
            pane: pane_id,
            row,
            col,
        };
        if let Some(out) = self.mouse.drag(cell, proto, self.mods_now()) {
            self.write_pane(out.pane, &out.bytes);
        }
    }

    fn report_motion_at(&mut self, id: u64, row: usize, col: usize) {
        if self.overlay_blocks_mouse() || self.modifiers.shift_key() {
            return;
        }
        let proto = mouse::Proto::from_mode(self.mode_of(id));
        let cell = mouse::Cell { pane: id, row, col };
        if let Some(out) = self.mouse.motion(cell, proto, self.mods_now()) {
            self.write_pane(out.pane, &out.bytes);
        }
    }

    fn wheel_view(&self, id: u64) -> mouse::View {
        let mode = self.mode_of(id);
        mouse::View {
            id,
            proto: mouse::Proto::from_mode(mode),
            alt_screen: mode.contains(TermMode::ALT_SCREEN),
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            alt_scroll: self.config.alt_screen_scroll_on(),
        }
    }

    /// Fire a toast for something the PROGRAM asked for. Rate-limited:
    /// the trigger is untrusted output, so it must not be able to spam.
    fn toast_from_pty(&mut self, title: &str, body: &str) {
        let now = Instant::now();
        if !toast_due(self.last_toast, now, TOAST_MIN_GAP) {
            return;
        }
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            self.last_toast = Some(now);
            toast::show(h, title, body);
        }
        #[cfg(not(windows))]
        {
            let _ = (title, body);
        }
    }

    fn has_selection(&self) -> bool {
        self.focused_pane().is_some_and(|pane| {
            let sel = pane.session.selection();
            match pane.visual_selection(sel.as_ref()) {
                Some(visual) => !visual.points.is_empty(),
                None => sel.as_ref().is_some_and(|sel| !sel.is_empty()),
            }
        })
    }

    /// Copy the current selection to the system clipboard; optionally clear it.
    ///
    /// `copy.clean` decides whether the TUI margin, trailing spaces and soft
    /// wraps come off. Copy-mode yanks come through here too, so the same
    /// setting covers `y`.
    fn copy_selection(&mut self, clear: bool) -> bool {
        self.copy_clipboard(clear, false)
    }

    /// Copy the selection cleaned, whatever `copy.clean` says.
    fn copy_selection_clean(&mut self) -> bool {
        self.copy_clipboard(false, true)
    }

    fn copy_clipboard(&mut self, clear: bool, force_clean: bool) -> bool {
        let Some(pane) = self.focused_pane() else {
            return false;
        };
        let claude = self.claude_active();
        let clean = force_clean || self.config.clean_copy().enabled(claude);
        let text = pane
            .session
            .copy_text(pane.visual_selection.as_ref(), clean, claude, clear);
        if clear {
            if let Some(pane) = self.focused_pane_mut() {
                pane.visual_selection = None;
            }
        }
        // `copy.trim_trailing` is independent of `copy.clean`: it strips the
        // trailing blanks of every line on the final clipboard text.
        let text = text.map(|t| {
            if self.config.copy_trim_trailing_on() {
                copyclean::trim_trailing_whitespace(&t)
            } else {
                t
            }
        });
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            self.set_clipboard(text);
            true
        } else {
            false
        }
    }

    /// The system clipboard, opened on first use. A failed open is retried
    /// next time rather than remembered.
    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }

    /// Which text or picture is on the clipboard, for [`mouse::RightPaste`].
    fn clipboard_key(&mut self) -> Option<u64> {
        match self.clipboard()?.get_text() {
            Ok(text) => Some(mouse::text_key(&text)),
            Err(_) => Some(pasted::clipboard_key()),
        }
    }

    fn clipboard_has_text(&mut self) -> bool {
        self.clipboard()
            .and_then(|c| c.get_text().ok())
            .is_some_and(|t| !t.is_empty())
    }

    /// Would a paste do something: text, or a picture this pane can be given?
    fn clipboard_has_paste(&mut self) -> bool {
        self.clipboard_has_text() || self.takes_picture()
    }

    /// Is there a picture to paste, and is the focused pane one that can open
    /// a file of this PC? A server cannot. An elevated window writes nothing
    /// into `~/.bayan`.
    fn takes_picture(&self) -> bool {
        let Some(session) = self.session() else {
            return false;
        };
        elevate::may_write_bayan(self.elevated) && !session.is_remote() && pasted::on_clipboard()
    }

    /// Save the clipboard's picture on a thread of its own; the answer types
    /// its path into the pane it was pasted in.
    fn paste_picture(&mut self) {
        // One at a time: a held key would save the same picture again and
        // again, and each save keeps the clipboard from the next.
        if self.saving_picture || !self.takes_picture() {
            return;
        }
        let Some(pane) = self.focused_pane_id() else {
            return;
        };
        let proxy = self.proxy.clone();
        let work = move || {
            let saved = pasted::save(&pasted::folder());
            let _ = proxy.send_event(UserEvent::Picture(pane, saved));
        };
        let named = std::thread::Builder::new().name("bayan-picture".into());
        self.saving_picture = named.spawn(work).is_ok();
    }

    fn picture_saved(&mut self, pane: u64, saved: Result<std::path::PathBuf, String>) {
        self.saving_picture = false;
        let path = match saved {
            Ok(path) => path,
            Err(error) => {
                let failed = tr("تعذر لصق الصورة", "Could not paste the picture");
                self.report_error(failed, &error);
                return;
            }
        };
        self.finish_spell_fix(); // its keys go before the path, not into it
        let Some((ti, pi)) = self.find_pane(pane) else {
            return;
        };
        let session = &mut self.tabs[ti].panes[pi].session;
        let mode = session.mode_flags();
        let full_screen = mode.contains(TermMode::ALT_SCREEN);
        let (shell, running) = pasted::reader(
            session.shell().to_string(),
            session.cmd_runs(),
            session.closing_ends(),
        );
        let Some(text) = pasted::argument(&path, &shell, &running, full_screen) else {
            return;
        };
        let body = term::normalize_paste(&text, mode.contains(TermMode::BRACKETED_PASTE));
        session.write(body.as_bytes());
        self.last_input = Instant::now();
        self.request_redraw();
    }

    fn set_clipboard(&mut self, s: String) {
        if let Some(c) = self.clipboard() {
            let _ = c.set_text(s);
        }
    }

    /// Indices of the active tab's panes that also receive typed input:
    /// every pane but the focused one while broadcast is on, else none.
    fn broadcast_targets(&self) -> Vec<usize> {
        self.tabs
            .get(self.active)
            .map(|t| {
                broadcast_targets(
                    t.broadcast,
                    t.panes.get(t.focused).is_some_and(|p| p.pass_lock),
                    t.panes.len(),
                    t.focused,
                )
            })
            .unwrap_or_default()
    }

    /// Ctrl+Shift+F3. Cycles the focused pane only: full → alt screen off → off.
    /// The config stays the default for panes that have not been toggled.
    fn toggle_bidi_reorder(&mut self) {
        let config_mode = self.config.bidi_mode();
        let Some(session) = self.session_mut() else {
            return;
        };
        session.cycle_bidi_reorder(config_mode);
        self.request_redraw();
    }

    /// The focused pane's effective BiDi mode: its toggle, or the config.
    fn focused_bidi_mode(&self) -> bidi_ctl::BidiReorder {
        let stored = self.session().map(|s| s.bidi_reorder());
        stored.flatten().unwrap_or_else(|| self.config.bidi_mode())
    }

    /// Ctrl+Shift+B. A tab with one pane has nobody to broadcast to.
    fn toggle_broadcast(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.broadcast = !t.broadcast && t.panes.len() > 1;
        }
        self.request_redraw();
    }

    /// Ctrl+Shift+Z: the focused pane fills the tab, or the split comes back.
    fn toggle_zoom(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.zoomed = !t.zoomed && t.panes.len() > 1;
        }
        // a drag in progress was measured against the old rects
        self.abandon_mouse();
        self.drag_divider = None;
        self.relayout_active();
        self.request_redraw();
    }

    /// Rebalance every split in the active tab so panes share space evenly.
    fn equalize_panes(&mut self) {
        let changed = self.tabs.get_mut(self.active).is_some_and(|t| {
            let many = t.panes.len() > 1;
            if many {
                t.layout.equalize();
            }
            many
        });
        if changed {
            self.abandon_mouse();
            self.drag_divider = None;
            self.relayout_active();
            self.request_redraw();
        }
    }

    /// The right-click menu's rows, for the active tab as it is now: copy
    /// only with a selection, the pane rows only with a split, and the
    /// zoom and broadcast rows saying which way they will flip.
    fn context_rows(&self) -> Vec<(PaletteRow, String)> {
        let (panes, zoomed, broadcast) =
            self.tabs.get(self.active).map_or((1, false, false), |t| {
                (t.panes.len(), t.zoomed, t.broadcast)
            });
        let mut rows = context_menu_rows(
            self.has_selection(),
            panes,
            zoomed,
            broadcast,
            self.menu_can_paste,
        );
        if let Some((_, found)) = &self.menu_word {
            let offered = self.speller.suggestions(&found.word).iter();
            let mut first: Vec<_> = offered
                .map(|s| (PaletteRow::SpellFix(s.clone()), s.clone()))
                .collect();
            first.push((
                PaletteRow::SpellLearn(found.word.clone()),
                tr("إضافة إلى القاموس", "Add to dictionary").to_string(),
            ));
            first.push((PaletteRow::Separator, String::new()));
            rows.splice(0..0, first);
        }
        // Leaving this one session running belongs to the pane clicked.
        if self.config.mux_enabled() && self.focused_is_mux() {
            rows.push((PaletteRow::DetachSession, mux::label_detach().to_string()));
        }
        // Phase 4b: Close pane sits alone at the bottom, in the destructive
        // ink; the confirm-close guard itself is unchanged.
        rows.push((PaletteRow::Separator, String::new()));
        rows.push((
            PaletteRow::Builtin(keybinds::Action::ClosePane),
            keybinds::Action::ClosePane.label().to_string(),
        ));
        rows
    }

    /// The marked word under the pointer, and its pane.
    fn misspelled_at(&mut self, pos: PhysicalPosition<f64>) -> Option<(u64, spell::Found)> {
        let (pane, id, row, col) = self.locate(pos)?;
        let row = usize::try_from(row).ok()?;
        let words = &self.tabs.get(self.active)?.panes.get(pane)?.frame.spell;
        let word = words.iter().find(|w| w.covers(row, col))?;
        Some((id, word.clone()))
    }

    /// The next keys of a spelling fix, once they are due.
    fn step_spell_fix(&mut self, now: Instant) {
        let Some(mut fix) = self.spell_fix.take_if(|fix| now >= fix.due()) else {
            return;
        };
        let Some((ti, pi)) = self.find_pane(fix.pane) else {
            return;
        };
        let session = &mut self.tabs[ti].panes[pi].session;
        let mut frame = pane_frame::PaneFrame::new();
        session.fill_frame(&mut frame, None);
        let (keys, done) = fix.step(&spell::scan(&frame), now);
        session.write(&keys);
        if !done {
            self.spell_fix = Some(fix);
        }
    }

    /// The next look of `BAYAN_OUTPUT_LINES`, or `None` once the list is open.
    fn debug_output_step(&mut self, now: Instant) -> Option<Instant> {
        let (query, at) = self.debug_output.take()?;
        let next = now + std::time::Duration::from_secs(1);
        let at = if now < at {
            at
        } else {
            let session = self.session_mut()?;
            if !session.last_output(1).is_empty() {
                self.open_output_lines();
                if let Some(p) = self.palette.as_mut() {
                    p.query = query;
                }
                return None;
            }
            // Enter at the prompt only: before it, nothing notes the command
            if session.at_prompt() {
                session.write(b"\r");
            }
            next
        };
        self.debug_output = Some((query, at));
        Some(at)
    }

    /// `BAYAN_SPELL`, on the focused pane's first marked word.
    fn debug_spell_step(&mut self, now: Instant) {
        let Some(hook) = self.debug_spell else {
            return;
        };
        if self.spell_fix.is_some() || self.palette.is_some() {
            return;
        }
        let Some((pane, at, word)) = self.tabs.get(self.active).and_then(|t| {
            let pane = t.panes.get(t.focused)?;
            Some((pane.id, t.focused, pane.frame.spell.first()?.clone()))
        }) else {
            return;
        };
        match hook {
            DebugSpell::Menu => {
                let rects = self.pane_rects();
                let (Some(r), Some(rect)) = (&self.renderer, rects.get(at)) else {
                    return;
                };
                self.cursor_pos = PhysicalPosition::new(
                    rect.0 as f64 + (word.start.1 as f64 + 0.5) * r.cell_w as f64,
                    rect.1 as f64 + (word.start.0 as f64 + 0.5) * r.cell_h as f64,
                );
                self.debug_spell = None;
                self.open_context_menu();
                self.request_redraw();
            }
            DebugSpell::Fix(left) => {
                let with = self.speller.suggestions(&word.word).first().cloned();
                self.debug_spell = left.checked_sub(1).map(DebugSpell::Fix);
                if let (Some(with), true) = (with, left > 0) {
                    self.spell_fix = Some(spell::Fix::new(pane, word, with, now));
                }
            }
        }
    }

    /// The user types: a fix still under way ends first.
    fn finish_spell_fix(&mut self) {
        if let Some(fix) = self.spell_fix.take() {
            let pane = fix.pane;
            self.write_pane(pane, &fix.hurry());
        }
    }

    /// Right-click: the menu opens under the pointer, on the pane that was
    /// clicked. It is the palette in menu mode, so the keyboard, the wheel
    /// and Esc already work on it.
    fn open_context_menu(&mut self) {
        // Phase 4c: sample the clipboard once, at open time.
        self.menu_can_paste = self.clipboard_has_paste();
        self.menu_word = self.misspelled_at(self.cursor_pos);
        let mut at = (self.cursor_pos.x, self.cursor_pos.y);
        // UI/UX 4g + Phase 4d: the menu never opens past the window edge,
        // and never past the monitor WORK area (taskbar included) either.
        let listed = self.context_rows();
        let width = self.menu_width_of(&listed, true);
        if let Some(w) = &self.window {
            let size = w.inner_size();
            let rows = menu::shapes(&listed, true);
            // the size the menu is really drawn at: an estimate that came out
            // short pushed the pointer up to where the real menu no longer
            // fit below it, so it flipped to the top of the window
            if let Some(r) = &self.renderer {
                let (fw, fh) = (size.width as usize, size.height as usize);
                let (x, y, mw, mh) = r.menu_layout(fw, fh, &rows, 0, at, width).card;
                let pos = w.outer_position().unwrap_or_default();
                let work = monitor_work_areas(&live_monitor_rects());
                let origin = clamp_menu_to_work(
                    (x as f64, y as f64),
                    (mw, mh),
                    (pos.x, pos.y),
                    (size.width, size.height),
                    &work,
                );
                at = render::menu_anchor_for(origin, mw);
            }
        }
        self.open_palette_rows(PaletteMode::ContextMenu { at }, String::new(), Vec::new());
        // UI/UX 4d: nothing is pre-highlighted; hover or the first arrow
        // chooses, so Enter cannot run an item the user never picked.
        if let Some(p) = self.palette.as_mut() {
            p.sel = MENU_NO_SEL;
        }
    }

    fn debug_open_menu(&mut self) {
        let size = self.window.as_ref().map(|w| w.inner_size());
        let Some((which, size)) = self.debug_menu.take().zip(size) else {
            return;
        };
        self.cursor_pos = PhysicalPosition::new(size.width as f64 / 2.0, 120.0);
        self.open_context_menu();
        if let Some(sub) = which.strip_prefix("tab") {
            self.palette = None;
            self.cursor_pos.y = 20.0;
            self.open_tab_menu(self.active);
            let at = |p: &Palette| {
                let colors =
                    |(r, _): &(PaletteRow, String)| *r == PaletteRow::Sub(menu::Sub::TabColors);
                p.extras.iter().position(colors)
            };
            if let ("-colors", Some(p)) = (sub, self.palette.as_mut()) {
                p.sel = at(p).unwrap_or(0);
                self.open_submenu(menu::Sub::TabColors, true);
            }
            return;
        }
        let kind = match which.as_str() {
            "shells" => menu::Sub::Shells,
            "history" => menu::Sub::History,
            "themes" => menu::Sub::Themes,
            _ => return,
        };
        let rows = self.context_rows();
        let row = rows.iter().position(|(r, _)| *r == PaletteRow::Sub(kind));
        if let (Some(row), Some(p)) = (row, self.palette.as_mut()) {
            p.sel = row;
            self.open_submenu(kind, true);
        }
    }

    /// Right-click on the tab bar, or the pane menu's «تبويب جديد بطرفية…»:
    /// the installed shells under the pointer. A row opens a new tab with
    /// that shell in the group on screen, through the same `PaletteRow::Shell`
    /// path the palette's «تبويب جديد — …» rows take.
    fn open_shell_menu(&mut self) {
        let at = (self.cursor_pos.x, self.cursor_pos.y);
        self.open_palette_rows(PaletteMode::ShellMenu { at }, String::new(), Vec::new());
    }

    /// The bar's menu button: what belongs to the window rather than to one
    /// pane, hanging from the button.
    fn open_bar_menu(&mut self) {
        let Some((r, w)) = self.renderer.as_ref().zip(self.window.as_ref()) else {
            return;
        };
        let (x, y, bw, h) = r.settings_button_rect(w.inner_size().width as usize);
        // the far edge of the card is the far edge of the button
        let at = if lang::rtl() { x } else { x + bw };
        let at = (f64::from(at), f64::from(y + h + 4));
        self.open_palette_rows(PaletteMode::TabMenu { at }, String::new(), bar_menu_rows());
        if let Some(p) = self.palette.as_mut() {
            p.sel = MENU_NO_SEL;
        }
    }

    /// Right-click on a tab: what is done with that tab. It comes on screen
    /// first, as a right-clicked pane takes the focus, so every row acts on
    /// what is seen.
    fn open_tab_menu(&mut self, ti: usize) {
        self.switch_tab(ti);
        let groups = self.tab_groups();
        let beside = |after| !groups::beside(&groups, self.active, after).is_empty();
        let folder = self.session().and_then(|s| s.spawn_cwd()).is_some();
        let rows = menu::tab_rows(folder, beside(false), beside(true));
        let at = (self.cursor_pos.x, self.cursor_pos.y);
        self.open_palette_rows(PaletteMode::TabMenu { at }, String::new(), rows);
        if let Some(p) = self.palette.as_mut() {
            p.sel = MENU_NO_SEL;
        }
    }

    /// Ctrl+Shift+R: the palette, in naming mode. Whatever is typed becomes
    /// the tab's name on Enter; the first row restores the folder name.
    fn open_rename_tab(&mut self) {
        let current = self
            .tabs
            .get(self.active)
            .and_then(|t| t.name.clone())
            .unwrap_or_default();
        self.open_palette_rows(PaletteMode::Rename(RenameTarget::Tab), current, Vec::new());
    }

    fn rename_tab(&mut self, name: Option<String>) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.name = name.as_deref().and_then(clean_tab_name);
        }
        self.save_state();
        self.request_redraw();
    }

    /// Ctrl+Shift+L: select and copy what the last finished command
    /// printed, read between its OSC 133 marks. The selection is the
    /// feedback: the copied block stays highlighted. It goes through
    /// `copy_selection`, so Claude rows are restored to logical order the
    /// same way a mouse copy is. Nothing happens without shell integration
    /// (cmd, or a shell Bayan did not wrap).
    /// The lines of the last finished command, to look through. Empty where
    /// no command finished, and then the list says so itself.
    fn open_output_lines(&mut self) {
        let lines = self.session().map(|s| s.last_output(output_list::LINES));
        let rows = (lines.unwrap_or_default().into_iter())
            .map(|(abs, line)| (PaletteRow::OutputLine(abs), line))
            .collect();
        self.open_palette_rows(PaletteMode::OutputLines, String::new(), rows);
    }

    fn copy_last_output(&mut self) {
        let Some(s) = self.session() else {
            return;
        };
        if !s.select_last_output() {
            return;
        }
        self.copy_selection(false);
        self.request_redraw();
    }

    /// The palette's "Keep the PC awake until the command ends", for the
    /// focused pane; chosen again it takes it back. The tab shows which.
    fn toggle_awake(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(pane) = tab.panes.get_mut(tab.focused) else {
            return;
        };
        pane.session.at_old_prompt();
        pane.awake = pane.awake.toggled(pane.work(), Instant::now());
        self.follow_awake();
        self.request_redraw();
    }

    /// Hold the PC awake while a command somebody asked it for runs, and not
    /// a moment longer. When to look again, if no output will say so.
    fn follow_awake(&mut self) -> Option<Instant> {
        let (mut holds, mut changed) = (false, false);
        let (now, mut again) = (Instant::now(), None::<Instant>);
        for pane in self.tabs.iter_mut().flat_map(|t| &mut t.panes) {
            if pane.awake != awake::Wish::Nothing {
                let look = pane.session.look_ahead(now);
                again = again.into_iter().chain(look).min();
                pane.awake = pane.awake.after(pane.work(), now);
                changed |= pane.awake == awake::Wish::Nothing;
                holds |= pane.awake.holds();
            }
        }
        if !holds {
            self.awake = None;
        } else if self.awake.is_none() {
            self.awake = awake::Hold::start();
            if self.awake.is_none() {
                let error = std::io::Error::last_os_error().to_string();
                for pane in self.tabs.iter_mut().flat_map(|t| &mut t.panes) {
                    pane.awake = awake::Wish::Nothing;
                }
                let label = list_row_label(&PaletteRow::KeepAwake, lang::get()).unwrap_or_default();
                self.report_error(label, &error);
            }
        }
        if changed {
            self.request_redraw();
        }
        again
    }

    /// Start or stop writing the focused pane's output to a file.
    fn toggle_log(&mut self) {
        // `~/.bayan` belongs to the user, and so could be a link by now
        if !elevate::may_write_bayan(self.elevated) {
            self.report_error(
                tr("نافذة مسؤول", "Administrator window"),
                tr("توقف التسجيل في الملف", "Logging to the file stopped"),
            );
            return;
        }
        let Some(session) = self.session() else {
            return;
        };
        let result = if session.logging() {
            session.stop_log().map(|path| {
                path.map(|path| format!("{}: {}", tr("حُفظ السجل", "History saved"), path.display()))
            })
        } else {
            session
                .start_log(&config::bayan_dir().join("logs"))
                .map(|path| {
                    let started = tr("بدأ التسجيل في الملف", "Logging to the file started");
                    Some(format!("● {started}: {}", path.display()))
                })
        };
        match result {
            Ok(text) => {
                self.config_notice = text.map(|text| ConfigNotice {
                    text,
                    until: Some(Instant::now() + std::time::Duration::from_secs(8)),
                })
            }
            Err(error) => self.report_error(
                tr("توقف التسجيل في الملف", "Logging to the file stopped"),
                &error.to_string(),
            ),
        }
        self.request_redraw();
    }

    fn export_scrollback(&mut self, with_times: bool) {
        use std::io::Write;
        let claude = self.claude_active();
        let Some(session) = self.session() else {
            return;
        };
        let text = if with_times {
            session.history_text_with_times(claude)
        } else {
            session.history_text(claude)
        };
        let result = (|| -> std::io::Result<std::path::PathBuf> {
            let dir = config::bayan_dir().join("exports");
            std::fs::create_dir_all(&dir)?;
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = dir.join(format!("bayan-{stamp}-{}.txt", std::process::id()));
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            file.write_all(text.as_bytes())?;
            file.flush()?;
            Ok(path)
        })();
        match result {
            Ok(path) => {
                self.config_notice = Some(ConfigNotice {
                    text: format!("{}: {}", tr("حُفظ السجل", "History saved"), path.display()),
                    until: Some(Instant::now() + std::time::Duration::from_secs(15)),
                })
            }
            Err(err) => self.report_error(
                tr("تعذر تصدير السجل", "Could not export history"),
                &err.to_string(),
            ),
        }
        self.request_redraw();
    }

    fn paste(&mut self) {
        let txt = self.clipboard().and_then(|c| c.get_text().ok());
        let Some(txt) = txt.filter(|t| !t.is_empty()) else {
            self.paste_picture();
            return;
        };
        self.paste_history.remember(&txt);
        // EasyTer's paste guard: confirm before a multi-line/huge paste.
        // `None` means the text is safe to type.
        self.arm_pending_paste(txt, None);
    }

    /// Hold `txt` for the confirm card. `fallback` is the reason when the
    /// guard itself is quiet — a quoted drop onto vim, or onto a shell that
    /// is not at its prompt. The card draws whenever this is set, including
    /// when the text has no control characters.
    fn arm_pending_paste(&mut self, txt: String, fallback: Option<term::PasteRisk>) {
        self.arm_pending(PendingKind::Paste, txt, fallback);
    }

    /// `arm_pending_paste` for a dropped path (R-01): if it needs a card, the
    /// card sends to the focused pane only; if not, it is typed there now.
    pub(crate) fn arm_pending_drop(&mut self, txt: String, fallback: Option<term::PasteRisk>) {
        self.arm_pending(PendingKind::Drop, txt, fallback);
    }

    fn arm_pending(&mut self, kind: PendingKind, txt: String, fallback: Option<term::PasteRisk>) {
        let (lines, chars, mut reason) = if let Some(g) =
            term::needs_paste_guard_with_limit(&txt, self.config.paste_warn_chars())
        {
            (g.lines, g.chars, g.risk.label().to_string())
        } else if let Some(risk) = fallback {
            (1, txt.chars().count(), risk.label().to_string())
        } else {
            match kind {
                PendingKind::Paste => self.send_paste(&txt),
                PendingKind::Drop | PendingKind::Command => self.send_focused(kind, &txt),
                PendingKind::ApproveLua | PendingKind::ReadClipboard | PendingKind::Reconnect => {}
            }
            return;
        };
        // R-01: say so when Enter will type this into more than one pane
        if kind == PendingKind::Paste {
            if let Some(note) = broadcast_note(self.broadcast_targets().len()) {
                reason.push_str(&note);
            }
        }
        self.pending_paste = Some(PendingPaste {
            kind,
            pane: self.focused_pane_id(),
            text: txt,
            lines,
            chars,
            reason,
            lua: None,
            scroll: 0,
            saw_end: true,
            editing: false,
        });
        self.request_redraw();
    }

    /// Enter on the confirm card (R-02): send it where its kind says, but
    /// only if the pane it was raised for is still the focused one.
    pub(crate) fn confirm_pending(&mut self) {
        let Some(p) = self.pending_paste.take() else {
            return;
        };
        if p.kind == PendingKind::ReadClipboard
            && !approval_ready(self.approve_not_before, Instant::now())
        {
            self.pending_paste = Some(p);
            return;
        }
        if p.kind == PendingKind::ReadClipboard {
            self.approve_not_before = None;
        }
        if p.kind == PendingKind::ApproveLua {
            self.approve_lua(p);
            self.after_confirm_card();
            self.request_redraw();
            return;
        }
        if !card_still_targets(p.pane, self.focused_pane_id()) {
            self.request_redraw();
            return;
        }
        match p.kind {
            PendingKind::Paste => self.send_paste(&p.text),
            PendingKind::Drop | PendingKind::Command => self.send_focused(p.kind, &p.text),
            PendingKind::ApproveLua => {}
            PendingKind::ReadClipboard => self.approve_clipboard_read(p.pane),
            PendingKind::Reconnect => self.confirm_ssh_reconnect(&p),
        }
        self.after_confirm_card();
        self.request_redraw();
    }

    /// Esc on the confirm card. A Lua file that was refused stays unapproved
    /// for this session; the next waiting file is raised. Esc on a reconnect
    /// card closes the dead pane the card was keeping open.
    pub(crate) fn dismiss_paste_card(&mut self, el: &ActiveEventLoop) {
        if let Some(hash) = self
            .pending_paste
            .as_ref()
            .and_then(|p| p.lua.as_ref())
            .map(|s| s.hash.clone())
        {
            self.lua_skipped.push(hash);
        }
        let dead = self
            .pending_paste
            .as_ref()
            .filter(|p| p.kind == PendingKind::Reconnect)
            .and_then(|p| p.pane);
        self.pending_paste = None;
        self.approve_not_before = None;
        if let Some(id) = dead {
            if let Some((ti, pi)) = self.find_pane(id) {
                self.remove_pane(ti, pi, el);
            }
        }
        self.after_confirm_card();
        self.request_redraw();
    }

    fn request_clipboard_read(&mut self, id: u64, kind: alacritty_terminal::term::ClipboardType) {
        if kind != alacritty_terminal::term::ClipboardType::Clipboard
            || !self.clipboard_read_allowed(id)
            || self.overlay_blocks_mouse()
            || self.search.is_some()
            || self.term_mode().contains(TermMode::VI)
        {
            return;
        }
        let label = self
            .tabs
            .get(self.active)
            .map(|t| t.label())
            .unwrap_or_default();
        self.approve_not_before = Some(Instant::now() + LUA_APPROVE_DELAY);
        self.pending_paste = Some(PendingPaste {
            kind: PendingKind::ReadClipboard,
            pane: Some(id),
            text: format!("{}: {}", tr("الجلسة", "Session"), label),
            lines: 1,
            chars: 0,
            reason: tr(
                "سيتم إرسال نص الحافظة إلى هذه اللوحة مرة واحدة؛ قد يصل إلى جهاز بعيد.",
                "Send clipboard text to this pane once; it may reach a remote host.",
            )
            .into(),
            lua: None,
            scroll: 0,
            saw_end: true,
            editing: false,
        });
        self.request_redraw();
    }

    fn clipboard_read_allowed(&self, id: u64) -> bool {
        term::allow_osc52_read(
            self.config.osc52_read_enabled(),
            self.window.as_ref().is_some_and(|w| w.has_focus()),
            self.osc52_pane_is_focused(id),
        )
    }

    fn approve_clipboard_read(&mut self, pane: Option<u64>) {
        let Some(id) = pane.filter(|&id| self.clipboard_read_allowed(id)) else {
            return;
        };
        // Read only here, after approval, and recheck the target. Never cache
        // clipboard contents on a PTY request or send to broadcast panes.
        let Some(text) = self.clipboard().and_then(|c| c.get_text().ok()) else {
            return;
        };
        let Some(reply) = term::approved_clipboard_reply(&text) else {
            self.report_error(
                tr("الحافظة كبيرة جدًا", "Clipboard too large"),
                tr(
                    "الحد الأقصى 64 كيبيبايت؛ لم يُرسل شيء.",
                    "Limit is 64 KiB; nothing was sent.",
                ),
            );
            return;
        };
        if self.focused_pane_id() == Some(id) {
            if let Some(session) = self.session_mut() {
                session.write(reply.as_bytes());
            }
        }
    }

    fn after_confirm_card(&mut self) {
        if self.pending_paste.is_some() {
            return;
        }
        self.show_next_lua_card();
        if self.pending_paste.is_none() {
            self.pump_lua_sends();
        }
    }

    fn show_next_lua_card(&mut self) {
        if self.pending_paste.is_some() {
            return;
        }
        let skipped = self.lua_skipped.clone();
        let Some(index) = self
            .lua_pending
            .iter()
            .position(|p| !skipped.iter().any(|h| h == &p.hash))
        else {
            return;
        };
        let script = self.lua_pending.remove(index);
        self.raise_lua_card(script);
    }

    fn raise_lua_card(&mut self, script: lua_host::PendingScript) {
        let text = script.preview.clone();
        let rows = card_preview(PendingKind::ApproveLua, &text);
        let saw_end = rows.len() <= LUA_CARD_ROWS;
        let mut reason = script.reason();
        if !saw_end {
            reason.push_str(tr(" — مرّر حتى آخر السكربت", " — scroll to the end"));
        }
        let lines = text.lines().count().max(1);
        let chars = text.chars().count();
        self.pending_paste = Some(PendingPaste {
            kind: PendingKind::ApproveLua,
            pane: None,
            text,
            lines,
            chars,
            reason,
            lua: Some(script),
            scroll: 0,
            saw_end,
            editing: false,
        });
    }

    /// Wheel and arrows while the approval card is up. Returns whether the
    /// card consumed the input.
    fn scroll_lua_card(&mut self, delta: i32) -> bool {
        let Some(p) = self.pending_paste.as_mut() else {
            return false;
        };
        if p.kind != PendingKind::ApproveLua {
            return false;
        }
        let rows = card_preview(p.kind, &p.text);
        let (_, scroll, _) = lua_card_window(&rows, p.scroll);
        if rows.len() <= LUA_CARD_ROWS {
            p.saw_end = true;
            p.scroll = scroll;
            return true;
        }
        let max = rows.len() - LUA_CARD_ROWS;
        let next = (scroll as i32 + delta).clamp(0, max as i32) as usize;
        p.scroll = next;
        if next >= max {
            p.saw_end = true;
        }
        true
    }

    fn scroll_lua_card_key(&mut self, key: &winit::keyboard::Key) -> bool {
        let lua = self
            .pending_paste
            .as_ref()
            .is_some_and(|p| p.kind == PendingKind::ApproveLua);
        if !lua {
            return false;
        }
        let delta = match key {
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::ArrowDown) => 1,
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::ArrowUp) => -1,
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::PageDown) => {
                LUA_CARD_ROWS as i32
            }
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::PageUp) => {
                -(LUA_CARD_ROWS as i32)
            }
            _ => return false,
        };
        self.scroll_lua_card(delta);
        true
    }

    fn approve_lua(&mut self, card: PendingPaste) {
        let Some(script) = card.lua.clone() else {
            return;
        };
        if !script.shows_everything() {
            self.approve_not_before = Some(std::time::Instant::now() + LUA_APPROVE_DELAY);
            self.raise_lua_card(script.reveal());
            self.request_redraw();
            return;
        }
        if !approval_ready(self.approve_not_before, std::time::Instant::now()) || !card.saw_end {
            self.pending_paste = Some(card);
            self.request_redraw();
            return;
        }
        self.approve_not_before = None;
        match lua_host::unchanged(&script) {
            Ok(()) => {
                lua_host::grant(&mut self.json_config, &script.hash);
                self.save_config();
                let outcome = lua_host::reload(&self.json_config, &config::bayan_dir());
                self.apply_lua_outcome(outcome);
            }
            Err(err) => {
                eprintln!("bayan: {err}");
                self.report_error(
                    tr("تعذر اعتماد السكربت", "Could not approve the script"),
                    tr(
                        "تغيّر الملف ويحتاج اعتمادًا جديدًا.",
                        "The file changed and needs approval again.",
                    ),
                );
                let outcome = lua_host::reload(&self.json_config, &config::bayan_dir());
                self.apply_lua_outcome(outcome);
            }
        }
    }

    fn apply_lua_outcome(&mut self, outcome: lua_host::Outcome) {
        self.json_config = outcome.persisted;
        self.config = outcome.config;
        self.triggers = trigger::TriggerSet::compile(&self.config.triggers);
        self.keymap = keybinds::effective_map(&self.config);
        lang::set(self.config.lang());
        self.apply_icon();
        self.lua_plugins = outcome.plugins;
        self.lua_pending = outcome.pending;
        self.lua_errors = outcome.shown;
        self.lua_notice = outcome.notice;
        for ti in 0..self.tabs.len() {
            self.refresh_tab_title(ti);
        }
        self.refresh_shell_profiles();
        self.reapply_image_limits();
        self.apply_always_on_top();
        if self.renderer.is_some() && !self.renderer_building {
            self.rebuild_renderer();
        }
        self.apply_opacity();
        self.report_lua_errors();
    }

    fn report_lua_errors(&mut self) {
        if let Some(notice) = self.lua_notice.take() {
            self.report_error(tr("مسؤول", "Administrator"), &notice);
        }
        if self.lua_errors.is_empty() {
            return;
        }
        let detail = self.lua_errors.join("\n");
        self.lua_errors.clear();
        self.report_error(tr("تعذر تشغيل لوا", "Lua did not run"), &detail);
    }

    fn fire_lua_chord(&mut self, chord: &str) -> bool {
        if !self.lua_plugins.has_binding(chord) {
            return false;
        }
        let sends = self.lua_plugins.fire(chord);
        self.lua_send_queue.extend(sends);
        if self.pending_paste.is_none() {
            self.pump_lua_sends();
        }
        self.request_redraw();
        true
    }

    fn pump_lua_sends(&mut self) {
        if self.pending_paste.is_some() {
            return;
        }
        if let Some(send) = self.lua_send_queue.pop_front() {
            let pane = self.focused_pane_id();
            self.pending_paste = Some(plugin_pending(&send.plugin, &send.text, pane));
        }
    }

    fn emit_lua_event(&mut self, event: &str, fields: &[(&str, &str)]) {
        let sends = self.lua_plugins.emit(event, fields);
        if sends.is_empty() {
            return;
        }
        self.lua_send_queue.extend(sends);
        if self.pending_paste.is_none() {
            self.pump_lua_sends();
        }
    }

    /// A drop or a plugin command into the FOCUSED pane only. A drop keeps
    /// the pane's own bracketed-paste mode; a plugin command is typed
    /// unbracketed so its CR runs it.
    fn send_focused(&mut self, kind: PendingKind, txt: &str) {
        let bracketed =
            kind == PendingKind::Drop && self.term_mode().contains(TermMode::BRACKETED_PASTE);
        let body = term::normalize_paste(txt, bracketed);
        self.last_input = Instant::now();
        if let Some(s) = self.session_mut() {
            s.write(body.as_bytes());
        }
        self.note_submit(body.as_bytes());
    }

    fn send_paste(&mut self, txt: &str) {
        self.finish_spell_fix();
        self.send_held_tab();
        let bracketed = self.term_mode().contains(TermMode::BRACKETED_PASTE);
        let body = term::normalize_paste(txt, bracketed);
        self.last_input = Instant::now(); // pasting is typing, blink-wise
                                          // broadcast: each other pane gets the paste wrapped for its own
                                          // bracketed-paste mode
        for pi in self.broadcast_targets() {
            let session = &mut self.tabs[self.active].panes[pi].session;
            let bracketed = session.mode_flags().contains(TermMode::BRACKETED_PASTE);
            session.write(term::normalize_paste(txt, bracketed).as_bytes());
        }
        // after the broadcast walk: a submitting Enter stays focused-only
        self.note_submit(body.as_bytes());
        if let Some(s) = self.session_mut() {
            s.write(body.as_bytes());
        }
    }

    /// The card a dropped SSH pane gets when the automatic budget is spent
    /// or off. The dead pane stays open under it: Enter respawns, Esc closes.
    fn raise_ssh_reconnect_card(&mut self, id: u64, command: String) {
        let host = shellintel::ssh_destination(&command)
            .map(|(_, host)| host)
            .unwrap_or_default();
        self.pending_paste = Some(PendingPaste {
            kind: PendingKind::Reconnect,
            pane: Some(id),
            lines: 1,
            chars: command.chars().count(),
            text: command,
            reason: format!("{} — {host}", tr("انقطع الاتصال", "The connection dropped")),
            lua: None,
            scroll: 0,
            saw_end: true,
            editing: false,
        });
        self.request_redraw();
    }

    /// That pane's program ended: close it; the last pane of the last tab
    /// closes Bayan. A lost SSH connection is made again or asked about
    /// (`ssh::ssh_exit_choice`), and output nobody has read yet stays. The
    /// second call for a pane that stayed is the key that closes it.
    fn pane_ended(&mut self, id: u64, el: &ActiveEventLoop) {
        let Some((ti, pi)) = self.find_pane(id) else {
            return;
        };
        let auto = self.config.ssh_auto_reconnect_on();
        let pane = &mut self.tabs[ti].panes[pi];
        if pane.ended.is_some() {
            self.remove_pane(ti, pi, el);
            return;
        }
        let code = pane.session.exit_code();
        let host = shellintel::ssh_destination(&pane.command).map(|(_, host)| host);
        let choice = if host.is_some() {
            let ended = ssh::Ended {
                code,
                last: &pane.session.last_lines(6),
                one_command: ssh::runs_one_command(&pane.command),
                stable: pane.born.elapsed() >= std::time::Duration::from_secs(60),
            };
            let attempt = self.ssh_reconnects.get(&pane.command).copied();
            ssh::ssh_exit_choice(&ended, auto, attempt.unwrap_or(0))
        } else if code.is_some_and(|c| c != 0) && pane.born.elapsed() < FAILED_AT_ONCE {
            ssh::SshExit::Keep
        } else {
            ssh::SshExit::Close
        };
        match choice {
            ssh::SshExit::Close => self.remove_pane(ti, pi, el),
            ssh::SshExit::Retry(attempt) => {
                self.ssh_reconnects.insert(pane.command.clone(), attempt);
                if !self.respawn_in_place(ti, pi) {
                    self.remove_pane(ti, pi, el);
                    return;
                }
                self.toast_from_pty(
                    tr("بيان — SSH", "Bayan — SSH"),
                    &format!("{} ({attempt})", tr("إعادة الاتصال", "Reconnecting")),
                );
            }
            ssh::SshExit::Card => {
                pane.ended = Some(Ended::Reconnect);
                if self.focused_pane_id() != Some(id) {
                    if ti != self.active {
                        self.tabs[ti].attention = true;
                    }
                    self.toast_from_pty(
                        tr("بيان — SSH", "Bayan — SSH"),
                        &format!(
                            "{} — {}",
                            tr("انقطع الاتصال", "The connection dropped"),
                            host.unwrap_or_default()
                        ),
                    );
                }
                // `redraw` raises the card once the pane is in front
                self.request_redraw();
            }
            ssh::SshExit::Keep => {
                pane.ended = Some(Ended::Keep);
                let close = tr("Enter أو Esc للإغلاق", "Enter or Esc closes");
                pane.session.note(&match code {
                    Some(code) => format!("[{code}]  {close}"),
                    None => close.to_string(),
                });
                self.request_redraw();
            }
        }
    }

    /// Put up the reconnect card of the pane in front, if it waits for one
    /// and nothing else is up. Several connections can drop at once, and the
    /// card is one: each waits here until its pane is looked at.
    fn raise_waiting_reconnect(&mut self) {
        let waiting = self
            .tabs
            .get(self.active)
            .and_then(|t| t.panes.get(t.focused))
            .filter(|p| p.ended == Some(Ended::Reconnect))
            .map(|p| (p.id, p.command.clone()));
        if let Some((id, command)) = waiting {
            if !self.overlay_blocks_mouse() {
                self.raise_ssh_reconnect_card(id, command);
            }
        }
    }

    /// Start a pane's command again where the pane is. The argv is re-split
    /// from the stored line, the same quoting it was built with.
    fn respawn_in_place(&mut self, ti: usize, pi: usize) -> bool {
        let old = &self.tabs[ti].panes[pi];
        let (command, cwd) = (old.command.clone(), old.session.spawn_cwd());
        let (program, args) = term::split_command(&command);
        let mut argv = vec![program];
        argv.extend(args);
        let Some(new) = self.spawn_pane_command(cwd.as_deref(), &command, Some(&argv)) else {
            return false;
        };
        self.abandon_mouse();
        let mut old = std::mem::replace(&mut self.tabs[ti].panes[pi], new);
        // Asked for as long as the program in this pane runs: it is the same one.
        if old.awake == awake::Wish::Program {
            self.tabs[ti].panes[pi].awake = old.awake;
        }
        drop_log_notice(&mut self.config_notice, &old.session);
        old.session.kill();
        self.relayout_active();
        self.sync_focus(None);
        self.request_redraw();
        true
    }

    /// Telnet as a tab. `spawn_pane_launch` answers its command line itself
    /// (`telnet::pane_target`): no process starts.
    fn spawn_telnet(&mut self, host: &str, port: u16) {
        let line = telnet::command(host, port);
        let cwd = self.session().and_then(|s| s.spawn_cwd());
        self.spawn_tab_named(cwd, &line, None, Some(format!("telnet {host}")));
    }

    /// Enter on the reconnect card: the same command again, in the same
    /// pane. A manual retry starts a fresh automatic budget.
    fn confirm_ssh_reconnect(&mut self, p: &PendingPaste) {
        self.ssh_reconnects.remove(&p.text);
        if let Some((ti, pi)) = p.pane.and_then(|id| self.find_pane(id)) {
            self.respawn_in_place(ti, pi);
        }
    }

    /// A CR/LF written to the focused pane submits whatever it was typing.
    /// At a password prompt the secret is on its way: drop the lock now;
    /// the next output re-arms it if the prompt comes back.
    /// From the photographs just taken: remember what was entered, then find
    /// the rest of what is being typed in the focused pane.
    fn refresh_suggestions(&mut self) {
        let on = self.config.command_suggestions_on() && !self.elevated;
        for pane in self.tabs.iter_mut().flat_map(|tab| &mut tab.panes) {
            pane.frame.ghost.clear();
            let kind = suggest::Kind::of(pane.session.shell()).filter(|_| on);
            for entered in pane.frame.submitted.drain(..) {
                if let Some(kind) = kind {
                    self.history.record(kind, &entered);
                }
            }
        }
        // a broadcast types in several panes, each at its own place
        if !on || !self.broadcast_targets().is_empty() {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(pane) = tab.panes.get_mut(tab.focused) else {
            return;
        };
        let typed = suggest::Kind::of(pane.session.shell()).zip(suggest::typed(&pane.frame));
        if let Some((kind, typed)) = typed {
            let rest = self.history.rest_of(kind, &typed).unwrap_or_default();
            pane.frame.ghost.push_str(rest);
        }
    }

    /// Take the suggestion on screen, or its first word. False when there is
    /// none, and the key is the shell's.
    fn take_suggestion(&mut self, all: bool) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return false;
        };
        let Some(pane) = tab.panes.get_mut(tab.focused) else {
            return false;
        };
        let ghost = std::mem::take(&mut pane.frame.ghost);
        if ghost.is_empty() {
            return false;
        }
        let taken = if all { &ghost } else { suggest::word(&ghost) };
        pane.session.write(taken.as_bytes());
        self.last_input = Instant::now();
        true
    }

    /// A key went out, so the suggestion on screen is about older text. The
    /// echo's frame brings the next one.
    fn drop_suggestion(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if let Some(pane) = tab.panes.get_mut(tab.focused) {
                pane.frame.ghost.clear();
            }
        }
    }

    /// Ctrl+R at an idle cmd prompt: the earlier commands, filtered by what
    /// is typed already. bash and PowerShell have their own.
    fn open_command_history(&mut self) -> bool {
        if self.elevated || !self.config.command_suggestions_on() {
            return false;
        }
        let Some(pane) = self
            .tabs
            .get(self.active)
            .and_then(|t| t.panes.get(t.focused))
        else {
            return false;
        };
        let kind = suggest::Kind::Cmd;
        if suggest::Kind::of(pane.session.shell()) != Some(kind) {
            return false;
        }
        let Some(typed) = suggest::typed(&pane.frame) else {
            return false;
        };
        let rows: Vec<_> = self
            .history
            .recent(kind)
            .map(|command| (PaletteRow::Recall(command.into()), chrome_text(command)))
            .collect();
        if rows.is_empty() {
            return false;
        }
        self.open_palette_rows(PaletteMode::CommandHistory, typed.trim().into(), rows);
        true
    }

    /// The branch of the folder each idle cmd prompt on screen stands in.
    fn refresh_branches(&mut self) {
        let on = self.config.git_branch_on() && !self.elevated;
        self.git.focus(self.focused_pane_id());
        let proxy = &self.proxy;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        for pane in &mut tab.panes {
            let frame = &mut pane.frame;
            frame.branch.clear();
            let idle = on && frame.input_at.is_some() && !frame.alt_screen && !frame.claude;
            if !idle || suggest::Kind::of(pane.session.shell()) != Some(suggest::Kind::Cmd) {
                continue;
            }
            if let Some((prompt, folder)) = &frame.prompt_cwd {
                let start = || start_git_refs(proxy);
                let branch = self.git.branch(pane.id, *prompt, folder, start);
                frame.branch.push_str(branch);
            }
        }
    }

    fn git_answered(&mut self, reply: git_refs::Reply) {
        match reply {
            git_refs::Reply::Head {
                pane,
                prompt,
                folder,
                label,
            } => {
                let tabs = &self.tabs;
                self.git
                    .keep(|id| tabs.iter().flat_map(|t| &t.panes).any(|p| p.id == id));
                self.git.answered(pane, prompt, &folder, label);
                self.request_redraw();
            }
            git_refs::Reply::Names { pane, typed, names } => {
                // Only for the Tab that waits, and only once: the user may
                // have typed on, pressed Tab twice or gone elsewhere.
                let asked = |wait: &TabWait| wait.typed.as_ref() == Some(&typed);
                if !self.tab_waits(pane) || !self.tab_wait.as_ref().is_some_and(asked) {
                    return;
                }
                self.tab_wait = None;
                if self.command_at_cmd().is_none_or(|(now, _)| now != typed) {
                    return;
                }
                let part = complete::need(&typed).map_or("", |(part, _)| part);
                let step = complete::step(part, names.iter().map(String::as_str));
                if !self.complete_with(&typed, step) {
                    // no such name: a file's, perhaps, and that is cmd's
                    self.write_to_focused(b"\t");
                }
            }
        }
    }

    /// What is typed at the focused pane's idle cmd prompt, and its folder.
    /// Read again, because keys may have come since the last frame.
    fn command_at_cmd(&mut self) -> Option<(String, String)> {
        let tab = self.tabs.get_mut(self.active)?;
        let pane = tab.panes.get_mut(tab.focused)?;
        if suggest::Kind::of(pane.session.shell()) != Some(suggest::Kind::Cmd) {
            return None;
        }
        pane.session.fill_frame(&mut pane.frame, None);
        let (_, folder) = pane.frame.prompt_cwd.clone()?;
        Some((suggest::typed(&pane.frame)?, folder))
    }

    /// Tab at an idle cmd prompt. False when the key is cmd's own.
    fn complete_command(&mut self) -> bool {
        if self.elevated || !self.config.tab_completion_on() || !self.broadcast_targets().is_empty()
        {
            return false;
        }
        let Some(pane) = self.focused_pane_id() else {
            return false;
        };
        if self.command_at_cmd().is_none() {
            return false;
        }
        if self.tab_waits(pane) {
            return true;
        }
        // The line can be a server's, painted to look like cmd's prompt, and
        // what is completed here would be sent to it.
        if self.session().is_none_or(|s| s.cmd_is_busy()) {
            return false;
        }
        let now = Instant::now();
        if self.echo_due(now).is_none() {
            return self.complete_now();
        }
        let wrote = self.session().map_or(now, |s| s.wrote_at);
        self.tab_wait = Some(TabWait {
            pane,
            wrote,
            typed: None,
        });
        true
    }

    /// Does a Tab wait in this pane, with nothing sent to it since, and the
    /// pane still the one that is typed in?
    fn tab_waits(&self, pane: u64) -> bool {
        let wait = self.tab_wait.as_ref();
        wait.is_some_and(|wait| wait.pane == pane)
            && self.palette.is_none()
            && self.focused_pane_id() == Some(pane)
            && self.session().map(|s| s.wrote_at) == wait.map(|wait| wait.wrote)
    }

    /// Something else is about to be sent to the pane: a Tab that waits goes
    /// first, to cmd, which reads its keys in the order they were pressed.
    fn send_held_tab(&mut self) {
        let Some(pane) = self.focused_pane_id() else {
            return;
        };
        if self.tab_waits(pane) {
            self.tab_wait = None;
            self.write_to_focused(b"\t");
        }
    }

    /// The line on screen lacks the keys cmd has not echoed yet, and a word
    /// finished from it would be wrong. When to look again, or `None` once
    /// everything sent is on it: output has come since and a moment passed,
    /// or none came for long, as after a key that changes nothing.
    fn echo_due(&self, now: Instant) -> Option<Instant> {
        let pane = self.focused_pane()?;
        let wrote = pane.session.wrote_at;
        let answered = pane.last_output.is_some_and(|at| at > wrote);
        let due = wrote + if answered { ECHO } else { NO_ECHO };
        (due > now).then_some(due)
    }

    /// The Tab that waited for the echo. Returns when to look again.
    fn step_tab(&mut self, now: Instant) -> Option<Instant> {
        let wait = self.tab_wait.as_ref()?;
        let (pane, asked) = (wait.pane, wait.typed.is_some());
        if !self.tab_waits(pane) {
            self.tab_wait = None;
            return None;
        }
        if asked {
            return None;
        }
        let due = self.echo_due(now);
        if due.is_none() {
            self.tab_wait = None;
            if !self.complete_now() {
                self.write_to_focused(b"\t");
            }
        }
        due
    }

    fn complete_now(&mut self) -> bool {
        let Some((typed, folder)) = self.command_at_cmd() else {
            return false;
        };
        match complete::need(&typed) {
            Some((part, complete::Source::Words(words))) => {
                let step = complete::step(part, words.split_whitespace());
                self.complete_with(&typed, step)
            }
            Some((_, complete::Source::Refs(kinds))) => {
                let Some(pane) = self.focused_pane_id() else {
                    return false;
                };
                let ask = git_refs::Ask::Names {
                    pane,
                    folder,
                    typed: typed.clone(),
                    kinds,
                };
                let proxy = &self.proxy;
                let asked = self.git.ask(ask, || start_git_refs(proxy));
                self.tab_wait = self.session().filter(|_| asked).map(|s| TabWait {
                    pane,
                    wrote: s.wrote_at,
                    typed: Some(typed),
                });
                asked
            }
            None => false,
        }
    }

    fn complete_with(&mut self, typed: &str, step: Option<complete::Step>) -> bool {
        match step {
            None => return false,
            Some(complete::Step::Write(rest)) => self.write_to_focused(rest.as_bytes()),
            Some(complete::Step::Choose(names)) => {
                let part = complete::need(typed).map_or("", |(part, _)| part);
                let before = &typed[..typed.len() - part.len()];
                let row = |name: String| {
                    let whole = format!("{before}{name} ");
                    (PaletteRow::Recall(whole), name)
                };
                // the whole list is copied for every frame it is on screen
                let more = names.len().saturating_sub(MAX_NAMES);
                let mut rows: Vec<_> = names.into_iter().take(MAX_NAMES).map(row).collect();
                if more > 0 {
                    let as_typed = PaletteRow::Recall(typed.to_string());
                    rows.push((as_typed, format!("… +{more}")));
                }
                self.open_palette_rows(PaletteMode::CommandHistory, String::new(), rows);
            }
        }
        true
    }

    fn write_to_focused(&mut self, bytes: &[u8]) {
        self.drop_suggestion();
        if let Some(session) = self.session_mut() {
            session.snap_to_bottom();
            session.write(bytes);
        }
        self.last_input = Instant::now();
    }

    /// Rub out what is typed and write `command` in its place, without Enter.
    fn recall_command(&mut self, command: &str) {
        let Some(pane) = self
            .tabs
            .get_mut(self.active)
            .and_then(|t| t.panes.get_mut(t.focused))
        else {
            return;
        };
        // read again: the prompt may have changed while the list was open
        pane.session.fill_frame(&mut pane.frame, None);
        let Some(typed) = suggest::typed(&pane.frame) else {
            return;
        };
        let mut keys = vec![0x7f; typed.chars().count()];
        keys.extend(command.as_bytes());
        pane.session.snap_to_bottom();
        pane.session.write(&keys);
    }

    fn note_submit(&mut self, bytes: &[u8]) {
        if !bytes.contains(&b'\r') && !bytes.contains(&b'\n') {
            return;
        }
        if let Some(t) = self.tabs.get_mut(self.active) {
            if let Some(p) = t.panes.get_mut(t.focused) {
                p.pass_lock = false;
            }
        }
    }

    fn scroll_lines(&mut self, n: i32) {
        if let Some(id) = self.focused_pane_id() {
            self.drop_smooth(id);
        }
        if let Some(s) = self.session() {
            s.scroll_display_by(n);
        }
        self.invalidate_focused_links();
        self.request_redraw();
    }

    /// Find the next search hit. Enter walks UP from the bottom (the match
    /// you can see is the one you want), Shift+Enter walks back down.
    /// The query of the open search bar and whether it is a regex.
    fn search_needle(&self) -> Option<(String, bool)> {
        let st = self.search.as_ref()?;
        if let Some(cells) = &st.selected_needle {
            return Some((cells.clone(), st.regex));
        }
        if !st.regex && self.claude_active() {
            if let Some(either) = claude_search_pattern(&st.query) {
                return Some((either, true));
            }
        }
        Some((st.query.clone(), st.regex))
    }

    fn search_step(&mut self, dir: Direction) {
        let Some((query, regex)) = self.search_needle().filter(|n| !n.0.is_empty()) else {
            return;
        };
        let Some(session) = self.session() else {
            return;
        };
        let hl = self.search.as_ref().and_then(|s| s.hl.clone());
        let (found, count) = session.search_step(&query, &hl, dir, regex);
        let status = match count {
            Some(c) => SearchStatus::Counted(c),
            None => SearchStatus::BadPattern,
        };
        if let Some(id) = self.focused_pane_id() {
            self.drop_smooth(id);
        }
        self.invalidate_focused_links();
        if let Some(st) = self.search.as_mut() {
            st.hl = found;
            st.status = status;
        }
        self.request_redraw();
    }

    /// A button of the search ([`render::FIND_BUTTONS`]).
    pub(crate) fn press_find(&mut self, button: Option<usize>) {
        match button {
            Some(0) => {
                if let Some(st) = self.search.as_mut() {
                    st.regex = !st.regex;
                    st.hl = None;
                    st.selected_needle = None;
                    st.status = SearchStatus::Idle;
                }
                self.search_refresh();
            }
            Some(1) => self.search_step(Direction::Left),
            Some(2) => self.search_step(Direction::Right),
            Some(_) => self.search = None,
            None => {}
        }
        self.request_redraw();
    }

    /// Keyboard handling while the search bar is open.
    fn search_input(&mut self, event: &KeyEvent, shift: bool) {
        if self.modifiers.control_key()
            && !self.modifiers.alt_key()
            && key_letter(event) == Some('v')
        {
            if let Some(text) = self.clipboard().and_then(|c| c.get_text().ok()) {
                self.search_push(&text);
            }
            self.request_redraw();
            return;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.search = None;
            }
            Key::Named(NamedKey::Enter) => {
                self.search_step(if shift {
                    Direction::Right
                } else {
                    Direction::Left
                });
                return; // search_step already redraws
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(st) = self.search.as_mut() {
                    st.query.pop();
                    st.hl = None;
                    st.selected_needle = None;
                    st.status = SearchStatus::Idle;
                }
                self.search_refresh();
            }
            _ => {
                if let Some(t) = event.text.as_ref() {
                    self.search_push(t);
                }
            }
        }
        self.request_redraw();
    }

    /// Typed or IME-committed text into the search query, controls dropped.
    /// Text for the palette's filter, or for the path an upload asks for.
    pub(crate) fn palette_type(&mut self, text: &str) {
        if let Some(p) = self.palette.as_mut() {
            p.query.extend(text.chars().filter(|c| !c.is_control()));
            p.rewind(); // a new filter invalidates the old position
        }
        self.sync_project_search();
        self.request_redraw();
    }

    pub(crate) fn search_push(&mut self, t: &str) {
        let Some(st) = self.search.as_mut() else {
            return;
        };
        st.push(t);
        self.search_refresh();
    }

    /// Live highlight and count while the bar is typed: the nearest hit at
    /// or above the current view, without moving it. Enter then steps from
    /// that highlight, so typing and stepping share one current hit.
    fn search_refresh(&mut self) {
        let Some((query, regex)) = self.search_needle() else {
            return;
        };
        if query.trim().is_empty() {
            if let Some(st) = self.search.as_mut() {
                st.hl = None;
                st.status = SearchStatus::Idle;
            }
            return;
        }
        let Some(session) = self.session() else {
            return;
        };
        let (hl, count) = session.search_live(&query, regex);
        if let Some(st) = self.search.as_mut() {
            st.hl = hl;
            st.status = match count {
                Some(c) => SearchStatus::Counted(c),
                None => SearchStatus::BadPattern,
            };
        }
    }

    /// M44: label every visible link of the focused pane, and what else can
    /// be copied from it, and own the keys until a label completes, Esc
    /// cancels, or the rows go stale.
    fn arm_hints(&mut self) {
        // labels stand on whole rows
        if let Some(id) = self.focused_pane_id() {
            self.snap_smooth(id);
        }
        let Some(session) = self.session() else {
            return;
        };
        let mut picks = session.viewport_picks();
        if picks.is_empty() {
            return;
        }
        // The short labels go to links, then to what stands nearest the prompt.
        picks.sort_by_key(|(row, pick)| (pick.link.is_none(), std::cmp::Reverse(*row)));
        picks.truncate(26 * 26);
        let labels = hint_labels(picks.len());
        self.hints = Some(HintState {
            chips: picks
                .into_iter()
                .zip(labels)
                .map(|((row, pick), label)| HintChip { row, label, pick })
                .collect(),
            prefix: String::new(),
        });
        self.sync_hint_chips();
        self.request_redraw();
    }

    /// The chips still matching the typed prefix, handed to the renderer.
    fn sync_hint_chips(&mut self) {
        let rect = self
            .tabs
            .get(self.active)
            .and_then(|t| self.pane_rects().get(t.focused).copied());
        let chips: Vec<HintChipView> = match (&self.hints, rect) {
            (Some(h), Some(rect)) => h
                .chips
                .iter()
                .filter(|c| c.label.starts_with(&h.prefix))
                .map(|c| {
                    let copies = hint_opens(&c.pick, false).is_none();
                    (rect, c.row, c.pick.start_col, c.label.clone(), copies)
                })
                .collect(),
            _ => Vec::new(),
        };
        if let Some(r) = self.renderer.as_mut() {
            r.hint_chips = chips;
        }
    }

    /// M44: a letter narrows the labels; one match opens its link through the
    /// same route a Ctrl+click uses, or copies what it stands for
    /// ([`hint_opens`]); none cancels, Esc always cancels.
    pub(crate) fn hint_input(&mut self, event: &KeyEvent, shift: bool) {
        if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
            self.cancel_hints();
            return;
        }
        let Some(c) = hint_letter(event.physical_key) else {
            return;
        };
        enum Next {
            Cancel,
            Narrow,
            Take(link::Pick),
        }
        let next = {
            let Some(h) = self.hints.as_mut() else {
                return;
            };
            h.prefix.push(c);
            let mut matching = h.chips.iter().filter(|ch| ch.label.starts_with(&h.prefix));
            match (matching.next(), matching.next()) {
                (None, _) => Next::Cancel,
                (Some(one), None) => Next::Take(one.pick.clone()),
                _ => Next::Narrow,
            }
        };
        match next {
            Next::Cancel => self.cancel_hints(),
            Next::Narrow => {
                self.sync_hint_chips();
                self.request_redraw();
            }
            Next::Take(pick) => {
                self.cancel_hints();
                let Some(span) = hint_opens(&pick, shift) else {
                    self.set_clipboard(pick.text);
                    return;
                };
                // a relative path is in the folder of the pane it was read in
                let cwd = self.focused_pane_id().and_then(|id| self.pane_link_cwd(id));
                let action = span.activate(
                    cwd.as_deref(),
                    elevate::configured_editor(self.elevated, self.config.editor.as_deref()),
                );
                match action {
                    link::Action::Refuse { reason, shown } => self.refuse_link(reason, &shown),
                    other => self.spawn_link_open(other),
                }
            }
        }
    }

    fn cancel_hints(&mut self) {
        if self.hints.take().is_some() {
            if let Some(r) = self.renderer.as_mut() {
                r.hint_chips = Vec::new();
            }
            self.request_redraw();
        }
    }

    /// M45: replay a recorded macro through the same apply path a typed key
    /// uses, with one redraw at the end (M14). An exit command ends the
    /// replay, as it ends the mode.
    fn replay_macro(&mut self, log: Vec<(copymode::Cmd, usize)>) {
        let mut exit = None;
        {
            let Some(s) = self.session() else {
                return;
            };
            let layout = self.renderer.as_ref().zip(
                self.tabs
                    .get(self.active)
                    .and_then(|tab| self.pane_rects().get(tab.focused).copied()),
            );
            for (cmd, times) in log {
                let times = if matches!(cmd, copymode::Cmd::Motion(_)) {
                    times.max(1)
                } else {
                    1
                };
                for _ in 0..times {
                    s.copy_mode_apply(cmd, layout);
                }
                match cmd {
                    copymode::Cmd::CopyAndExit => {
                        exit = Some(true);
                        break;
                    }
                    copymode::Cmd::Exit => {
                        exit = Some(false);
                        break;
                    }
                    _ => {}
                }
            }
        }
        if let Some(copy) = exit {
            if copy {
                self.copy_selection(false);
            }
            self.exit_copy_mode();
        }
        self.invalidate_focused_links();
        self.request_redraw();
    }

    /// M46: the saved-layout list, plus the save-current entry.
    fn layout_rows(&self) -> Vec<(PaletteRow, String)> {
        let mut rows: Vec<(PaletteRow, String)> = self
            .layouts
            .iter()
            .flat_map(|l| {
                [
                    (
                        PaletteRow::LayoutApply(l.name.clone()),
                        format!("{}  ({})", chrome_text(&l.name), l.panes.len()),
                    ),
                    (
                        PaletteRow::LayoutDelete(l.name.clone()),
                        format!("{}: {}", tr("حذف", "Delete"), chrome_text(&l.name)),
                    ),
                ]
            })
            .collect();
        rows.push((
            PaletteRow::OpenSaveLayout,
            tr("حفظ التخطيط الحالي…", "Save current layout…").to_string(),
        ));
        rows
    }

    /// M46: snapshot the active tab's tree, commands and gated folders.
    fn capture_layout(&self, name: &str) -> Option<layouts::Layout> {
        let tab = self.tabs.get(self.active)?;
        let panes: Vec<layouts::SavedPane> = tab
            .panes
            .iter()
            .map(|p| layouts::SavedPane {
                command: p.command.clone(),
                cwd: p.session.spawn_cwd(),
            })
            .collect();
        layouts::capture(name, &tab.layout, panes)
    }

    /// Another window may have saved a layout since this one started.
    fn reread_layouts(&mut self) {
        #[cfg(not(test))]
        if elevate::may_write_bayan(self.elevated) {
            if let Some(list) = layouts_path().and_then(|p| layouts::read(&p)) {
                self.layouts = list;
            }
        }
    }

    fn persist_layouts(&self) {
        if elevate::may_write_bayan(self.elevated) {
            save_layouts(&self.layouts);
        }
    }

    /// M46: a new tab with the saved arrangement: pane 0 spawns with the
    /// tab, the remaining leaves spawn in tree order through the same pane
    /// spawn path a split uses, then the saved tree (and its weights) is
    /// installed. A failed spawn keeps what was built, never a wrong tree.
    fn apply_layout(&mut self, name: &str) {
        let Some(layout) = self.layouts.iter().find(|l| l.name == name).cloned() else {
            return;
        };
        let Some(first) = layout.panes.first().cloned() else {
            return;
        };
        let cwd = first.cwd.as_deref().and_then(term::accept_local_cwd);
        let before = self.tabs.len();
        self.spawn_tab_named(cwd, &first.command, None, Some(layout.name.clone()));
        if self.tabs.len() == before {
            return; // no tab came up: the one on screen is not ours to split
        }
        let mut next = 1usize;
        self.build_layout_node(&layout.tree.clone(), 0, &layout.panes, &mut next);
        let built = self
            .tabs
            .get(self.active)
            .map(|t| t.panes.len())
            .unwrap_or(0);
        if built == layout.panes.len() {
            if let Some(t) = self.tabs.get_mut(self.active) {
                t.layout = layout.tree.clone();
            }
        }
        self.relayout_active();
        self.sync_focus(None);
        self.save_state();
        self.request_redraw();
    }

    /// Depth-first leaf order matches the stored leaf indices: child 0 keeps
    /// the current pane, each later child spawns one and splits it off.
    fn build_layout_node(
        &mut self,
        node: &layout::Node,
        at: usize,
        panes: &[layouts::SavedPane],
        next: &mut usize,
    ) {
        let layout::Node::Split { axis, children, .. } = node else {
            return;
        };
        for (i, child) in children.iter().enumerate() {
            let idx = if i == 0 {
                at
            } else {
                let Some(sp) = panes.get(*next).cloned() else {
                    return;
                };
                *next += 1;
                if self
                    .tabs
                    .get(self.active)
                    .is_none_or(|t| t.panes.len() >= MAX_PANES_PER_TAB)
                {
                    return;
                }
                let cwd = sp.cwd.as_deref().and_then(term::accept_local_cwd);
                let Some(pane) = self.spawn_pane_command(cwd.as_deref(), &sp.command, None) else {
                    return;
                };
                let Some(t) = self.tabs.get_mut(self.active) else {
                    return;
                };
                let new = t.panes.len();
                t.layout.split(at, *axis, new);
                t.panes.push(pane);
                new
            };
            self.build_layout_node(child, idx, panes, next);
        }
    }

    /// Paint one frame.
    ///
    /// Callers enter this only while the window is showing. The minimized
    /// idle gate counts entries here and presents inside it, and requires
    /// both to stay at zero while a minimized window has a busy background
    /// tab. `RedrawRequested` checks first; do not add an early return in
    /// front of that count.
    fn redraw(&mut self) {
        self.sync_theme_preview();
        self.raise_waiting_reconnect();
        crate::prof::note_redraw();
        self.drew_at = Some(Instant::now());
        // a frame for a GPU that is gone would name textures it no longer has
        if self.gpu.as_ref().is_some_and(screen::Screen::is_dead) {
            self.replace_lost_gpu();
        }
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.forget_wait();
        }
        let _span = crate::prof::span(0);
        // One photograph per pane per frame: the active tab's panes get the
        // full frame (draw, screen reader, scrollbar); every other tab's
        // focused pane gets meta facts only (cockpit) — a background tab
        // must not pay for a grid it will not draw. Every consumer below
        // reads these values; none takes the session locks.
        let cell_px = self.renderer.as_ref().map(|r| {
            (
                r.cell_w.round().max(1.0) as u32,
                r.cell_h.round().max(1.0) as u32,
            )
        });
        // An administrator window loads no spell checker into itself.
        let spell_check = self.config.spell_check_on() && !self.elevated;
        if let Some(tab) = self.tabs.get_mut(self.active) {
            for pane in &mut tab.panes {
                pane.session.fill_frame(&mut pane.frame, cell_px);
                claude_box::learn(&mut pane.frame);
                pane.frame.spell = if spell_check {
                    self.speller.marks(&pane.frame, || {
                        let proxy = self.proxy.clone();
                        spell::start(move |word, verdict| {
                            proxy.send_event(UserEvent::Spelled(word, verdict)).is_ok()
                        })
                    })
                } else {
                    Vec::new()
                };
            }
        }
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if i == self.active {
                continue;
            }
            if let Some(pane) = tab.panes.get_mut(tab.focused) {
                pane.session.fill_facts(&mut pane.frame);
            }
        }
        self.refresh_suggestions();
        self.refresh_branches();
        // Before a client, this is a flag check. After one, an unchanged
        // stamp does not walk the grid; a flood builds at about 10 Hz.
        self.publish_reader();
        // A scroll under a still pointer moves the link. Refresh only while
        // a hover is showing, and never during a drag: that path must not
        // redraw on every pixel.
        if self.link_hover.is_some() && !self.mouse.selecting && self.mouse.grabbed_pane().is_none()
        {
            let pos = self.cursor_pos;
            let _ = self.refresh_link_hover(pos);
        }
        // the bar's visibility is a per-frame fact (tab count × setting)
        let hide = self.config.hide_single_tab_on() && self.tabs.len() <= 1;
        let chip = self.group_chip();
        if let Some(r) = self.renderer.as_mut() {
            r.set_bar_hidden(hide);
            r.set_group_chip(chip);
        }
        // computed before the gpu/renderer borrows (they read &self broadly)
        let cockpit_entries = if self.cockpit {
            self.cockpit_entries()
        } else {
            Vec::new()
        };
        let side_width = self.side_width();
        if let Some(r) = self.renderer.as_mut() {
            r.wrap_side_sentence(side_width, &self.side.rows);
        }
        let side_geo = self.side_geo();
        let side_tabs = match side_geo {
            Some((_, side::Section::Tabs)) => self.cockpit_entries(),
            _ => Vec::new(),
        };
        if let Some(r) = self.renderer.as_mut() {
            r.side_open = side_geo.is_some();
            r.side_w = side_geo.map_or(0, |(geo, _)| geo.panel.2);
        }
        let settings_open = self.settings.is_some();
        // read before the renderer is borrowed below
        let settings_values: Vec<(Row, Value)> = if settings_open {
            Row::all()
                .map(|row| (row, self.setting_value(row)))
                .collect()
        } else {
            Vec::new()
        };
        let settings_menu_items: Vec<String> = match &self.settings_menu {
            Some((k, q, _, _)) => self.settings_menu_items(*k, q),
            None => Vec::new(),
        };
        self.measure_menu();
        let settings_menu_current = self
            .settings_menu
            .as_ref()
            .and_then(|(k, ..)| self.settings_menu_current(*k, &settings_menu_items));
        let cursor_style = self.config.cursor();
        let (cursor_on, _) = self.cursor_blink_state();
        self.blink_drawn_on = cursor_on;
        let shortcuts_view: Option<(Vec<render::ShortcutRow>, usize, bool, Option<String>)> =
            self.shortcuts.as_ref().map(|st| {
                let rows = self
                    .keymap
                    .iter()
                    .map(|(a, c)| render::ShortcutRow {
                        label: a.label().to_string(),
                        chord: c.display(),
                        custom: *c != a.default_chord(),
                    })
                    .collect();
                (rows, st.sel, st.capturing, st.flash.clone())
            });
        let posh_view: Option<PoshView> = self
            .posh
            .as_ref()
            .map(|p| (p.names.clone(), p.previews.clone(), p.sel));
        // computed before the renderer is borrowed, like close_msg above
        let themes = match self.palette {
            Some(_) => render::gallery(),
            None => Vec::new(),
        };
        let tab_color = self.tabs.get(self.active).and_then(|t| t.color);
        let palette_view = |p: &Palette| {
            // every built-in row shows its live shortcut, so the menu and the
            // palette teach the keys (a rebinding shows up here too)
            let listed = self.rows_of(p, &p.query);
            let shapes = menu::shapes(&listed, p.quick());
            let sel = chosen_row(&listed, p.sel);
            let rows: Vec<render::MenuRow> = listed
                .into_iter()
                .zip(shapes)
                .map(|((row, label), shape)| render::MenuRow {
                    quick: shape == menu::Shape::Quick,
                    // in the theme menu the swatch is the picture
                    icon: menu::icon(&row, tab_color).filter(|_| {
                        !matches!(p.mode, PaletteMode::SubMenu { .. })
                            || !matches!(row, PaletteRow::Theme(_))
                    }),
                    submenu: matches!(row, PaletteRow::Sub(_)),
                    aside: matches!(row, PaletteRow::CopyOutputLines(_)),
                    swatch: match &row {
                        PaletteRow::Theme(ThemePick::Named(i)) => {
                            themes.get(*i).map(|t| render::swatch(t.bg, &t.palette))
                        }
                        PaletteRow::Theme(ThemePick::Mode(c)) => {
                            let c = theme::pair(*c, self.config.system_apps_light);
                            Some(render::swatch(c.bg, &c.palette))
                        }
                        PaletteRow::TabColor(Some(c)) => menu::tab_color(*c).map(|c| [c; 5]),
                        _ => None,
                    },
                    hint: row_shortcut(&self.keymap, &row),
                    separator: matches!(row, PaletteRow::Separator),
                    destructive: p.mode.menu_anchor().is_some()
                        && matches!(
                            row,
                            PaletteRow::Builtin(keybinds::Action::ClosePane)
                                | PaletteRow::CloseTabs(menu::Closing::This)
                        ),
                    label,
                })
                .collect();
            let sel = menu_view_sel(sel, rows.len());
            PaletteView {
                query: p.query.clone(),
                rows,
                sel,
                first: p.first,
                width: p.width,
                anchor: p.mode.menu_anchor(),
                tab: palette_tab(p.mode),
            }
        };
        // a menu under another is drawn first
        let mut palette_views: Vec<PaletteView> = self
            .palette
            .iter()
            .flat_map(|p| p.chain())
            .map(palette_view)
            .collect();
        palette_views.reverse();
        let close_msg = self.pending_close.map(|target| self.close_message(target));
        let can_keep = self.card_can_keep();
        let tip_covered = self.tip_covered();
        let rects = self.pane_rects();
        let sb_content = self.content_rect();
        let sb_pad = self.padding_physical();
        let sb_width = self.scrollbar_width_px();
        let (divider_lines, room) = (self.divider_lines(), self.seam_room());
        // what the search finds in view, to mark all of it
        let search_all = match self.search_needle().filter(|n| !n.0.trim().is_empty()) {
            Some((query, regex)) => (self.session())
                .map_or_else(Vec::new, |session| session.search_in_view(&query, regex)),
            None => Vec::new(),
        };
        // the bar shows the active group's tabs only
        let timeout_now = Instant::now();
        let tab_infos: Vec<render::TabInfo> = self
            .visible_tabs()
            .0
            .into_iter()
            .map(|i| (i, &self.tabs[i]))
            .map(|(i, t)| {
                let title = match self.command_timeout_text(t, timeout_now) {
                    Some(left) => format!("{} · {left}", t.label()),
                    None => t.label(),
                };
                render::TabInfo {
                    title,
                    busy: t.busy(i == self.active),
                    attention: t.wants_you(i == self.active),
                    active: i == self.active,
                    icon: t.icon(),
                    progress: t.progress(),
                    // The colour picked in the tab's menu, then its profile's;
                    // `session_colors` colors any tab that has neither.
                    color: (t.color.and_then(menu::tab_color))
                        .or_else(|| t.profile.as_ref().and_then(|p| p.color))
                        .or_else(|| {
                            self.config
                                .session_color(t.name.as_deref().unwrap_or(&t.title))
                        }),
                }
            })
            .collect();
        let config_notice = self.config_notice.clone();
        let sticky_on = self.sticky_on();
        // Owned Arc so a later `request_redraw` can borrow `self` while
        // this handle is still used for the present and the first show.
        let Some(window) = self.window.clone() else {
            return;
        };
        let px = window.inner_size();
        if px.width == 0 || px.height == 0 {
            return;
        }
        // Reuse last frame's buffers: keep the capacity, drop the contents.
        // Both are put back below (every early return included) so a full
        // repaint never reallocates the vertex/image scratch.
        let mut verts = std::mem::take(&mut self.frame_verts);
        let mut sprites = std::mem::take(&mut self.frame_sprites);
        verts.clear();
        sprites.clear();
        self.end_sftp_out_of_sight();
        let ask_card = self.ask_visible();
        self.keep_ime_from(ask_card);
        match (self.renderer.as_mut(), self.tabs.get_mut(self.active)) {
            (Some(renderer), Some(tab)) if !rects.is_empty() => {
                if dev_hook("BAYAN_ATLAS_RESET").is_some() {
                    renderer.stress_reset_atlas();
                }
                renderer.begin_frame();
                let (fw, fh) = (px.width as i32, px.height as i32);
                let side = side_geo.as_ref().map_or(0, |(geo, _)| geo.panel.2);
                let sheet = renderer.sheet_rect(fw, fh, side);
                renderer.draw_frame(&mut verts, fw, fh, sheet);
                self.bars.begin_frame();
                let bordered = tab.panes.len() > 1 && !tab.zoomed;
                renderer.light_room = if bordered { sb_pad.min(room) } else { sb_pad };
                let focused = rects.get(tab.focused).filter(|_| bordered);
                let focused =
                    focused.map(|&(x, y, w, h)| (x - room, y - room, w + room * 2, h + room * 2));
                renderer.draw_dividers(&mut verts, &divider_lines, focused);
                let (auto_follow, claude_manual) = (self.auto_follow, self.claude_manual);
                term::set_claude_follow(auto_follow, claude_manual, self.config.bidi_mode());
                let mut focused_copy = false;
                for (pi, (pane, rect)) in tab.panes.iter_mut().zip(&rects).enumerate() {
                    if !rect_visible(rect) {
                        continue; // a pane zoomed away is not drawn
                    }
                    let focused = pi == tab.focused;
                    // The photograph was filled at the top of this redraw;
                    // every fact below reads it — no session locks here.
                    let frame = &pane.frame;
                    // Explicit BDSM suppresses reordering for the whole pane,
                    // Claude restoration included, and only while the command
                    // is running or the alt screen is up. honor_bdsm defaults on.
                    // The Arc is the frame's snapshot: cloning it does not copy
                    // the stamp list. alt_off also counts ?47 and ?1047.
                    let mode = frame
                        .bidi_reorder
                        .unwrap_or_else(|| self.config.bidi_mode());
                    let alt = mode.effective_alt(frame.alt_screen, frame.tracked_alt);
                    let (reorder, use_stamps) = frame.bidi.presentation(
                        mode,
                        self.config.honor_bdsm(),
                        !frame.running_cmd.is_empty(),
                        alt,
                    );
                    let claude_pane = reorder
                        && if !auto_follow {
                            claude_manual
                        } else {
                            frame.claude
                        };
                    // copy mode: a solid block that does not blink, so the
                    // cursor reads as the selection's, not the shell's
                    let copy_mode = frame.vi_mode;
                    if focused {
                        focused_copy = copy_mode;
                    }
                    let history = frame.history;
                    let off = frame.display_offset;
                    let line_dir: Vec<bidi_ctl::ParagraphDir> = if use_stamps {
                        (0..frame.rows)
                            .map(|li| {
                                frame.bidi.direction_at(bidi_ctl::viewport_line_abs(
                                    frame.evicted,
                                    history,
                                    off,
                                    li as u64,
                                ))
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let peek_dir = if use_stamps {
                        frame.bidi.direction_at(bidi_ctl::peek_line_abs(
                            frame.evicted,
                            history,
                            off,
                        ))
                    } else {
                        bidi_ctl::ParagraphDir::Default
                    };
                    let (link_hover, link_tip) = match &self.link_hover {
                        Some(h) if h.pane_id == pane.id => {
                            let row = if h.row < 0 {
                                scroll::PEEK_ROW
                            } else {
                                h.row as usize
                            };
                            (Some((row, h.start_col, h.end_col)), Some(&h.target))
                        }
                        _ => (None, None),
                    };
                    let view = render::PaneView {
                        rect: *rect,
                        focused,
                        cursor: if copy_mode {
                            config::CursorStyle::Block
                        } else {
                            cursor_style
                        },
                        cursor_on: cursor_on || copy_mode,
                        bordered,
                        claude: claude_pane,
                        claude_from: if alt || !auto_follow {
                            None
                        } else {
                            frame.claude_from_grid
                        },
                        reorder,
                        bidi_mode: mode,
                        line_dir: &line_dir,
                        search_match: if focused {
                            self.search.as_ref().and_then(|s| s.hl.as_ref())
                        } else {
                            None
                        },
                        search_all: if focused { &search_all } else { &[] },
                        marks: &frame.marks,
                        link_hover,
                        link_tip,
                        peek_dir,
                        scroll_px: if alt || !self.config.smooth_scroll_on() {
                            0
                        } else {
                            let sub = self.smooth.get(&pane.id).map(|s| s.subline).unwrap_or(0.0);
                            scroll::offset_px(sub, renderer.cell_h)
                        },
                    };
                    // after the view: an image rides the same sub-line
                    // shift as the row it is anchored to
                    sprites.extend(render::image_sprites(
                        *rect,
                        renderer.cell_w,
                        renderer.cell_h,
                        frame.evicted.saturating_add(history),
                        off,
                        view.scroll_px,
                        &frame.images,
                        frame.columns,
                        &|line| {
                            let vrow = line as i64 - (frame.evicted.saturating_add(history)) as i64
                                + off as i64;
                            if vrow < 0 || vrow as usize >= frame.rows {
                                return false;
                            }
                            let span = frame.row_spans[vrow as usize].clone();
                            let text: String = frame.cells[span].iter().map(|c| c.c).collect();
                            crate::bidi::line_is_rtl_visual(&text)
                        },
                    ));
                    let rows = frame.rows;
                    let visual = pane.visual_selection(frame.selection.as_ref());
                    renderer.draw_pane_with_selection(&mut verts, &view, frame, visual);
                    if let Some(sticky) = frame.sticky.as_ref().filter(|_| sticky_on && !copy_mode)
                    {
                        renderer.draw_sticky(&mut verts, *rect, sticky);
                    }
                    // Smooth scroll's sub-line remainder is the fraction's
                    // unit: lines in [0, 1) added to display_offset. Zero on
                    // the alternate screen and with smooth scroll off.
                    let fraction = if view.scroll_px > 0 {
                        self.smooth.get(&pane.id).map_or(0.0, |s| s.subline)
                    } else {
                        0.0
                    };
                    let place = scrollbar::Place::new(history as usize + rows, rows, off as usize)
                        .with_fraction(fraction);
                    let side = self.config.scrollbar.side();
                    let width = sb_width;
                    let autohide = self.config.scrollbar.autohide_on();
                    let room = sb_content
                        .map(|c| scrollbar::room_px(pi, &rects, side, c, sb_pad))
                        .unwrap_or(0);
                    let now = Instant::now();
                    self.bars.observe(pane.id, off as usize, now);
                    let engaged = self.bars.hover == Some(pane.id) || self.bars.dragging(pane.id);
                    if scrollbar::shown(autohide, engaged, self.bars.last_of(pane.id), now) {
                        if let Some(geom) = scrollbar::layout(*rect, side, width, room, place, alt)
                        {
                            // clip to the gutter, so a quad cannot land on a cell
                            renderer.draw_scrollbar(
                                &mut verts, geom.track, geom.track, geom.thumb, engaged,
                            );
                            self.bars.mark_painted(pane.id);
                        }
                    }
                }
                renderer.use_ui_metrics(true);
                let hint = copy_mode_text(focused_copy, self.macros.recording());
                let find = match (&self.search, &hint) {
                    (Some(s), _) => Some(render::Corner::Find {
                        query: &s.query,
                        regex: s.regex,
                        count: search_tail(s.status),
                    }),
                    (None, Some(hint)) => Some(render::Corner::Hint(hint)),
                    (None, None) => None,
                };
                renderer.draw_chrome(
                    &mut verts,
                    px.width as usize,
                    px.height as usize,
                    &tab_infos,
                    find,
                    elevate::title_badge(self.elevated),
                );
                if let Some((geo, section)) = &side_geo {
                    renderer.draw_side(&mut verts, geo, *section, &self.side, &side_tabs);
                }
                if self.cockpit {
                    renderer.draw_cockpit(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        &cockpit_entries,
                        self.cockpit_sel,
                    );
                }
                if settings_open {
                    let menu = self
                        .settings_menu
                        .as_ref()
                        .map(|(kind, query, sel, scroll)| render::settings::MenuView {
                            kind: *kind,
                            query,
                            sel: *sel,
                            current: settings_menu_current,
                            scroll: *scroll,
                            items: &settings_menu_items,
                        });
                    let value = |row: Row| {
                        let found = settings_values.iter().find(|(r, _)| *r == row);
                        found.map_or(Value::Pick(None), |(_, v)| v.clone())
                    };
                    renderer.draw_settings(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        &render::settings::View {
                            value: &value,
                            query: &self.settings_query,
                            focus: self.settings_focus,
                            hover: self.settings_hover,
                            menu,
                        },
                    );
                }
                if let Some((rows, sel, capturing, flash)) = &shortcuts_view {
                    renderer.draw_shortcuts(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        rows,
                        *sel,
                        *capturing,
                        flash.as_deref(),
                    );
                }
                for view in &palette_views {
                    if let Some(anchor) = view.anchor {
                        renderer.draw_menu(
                            &mut verts,
                            px.width as usize,
                            px.height as usize,
                            &view.rows,
                            view.sel,
                            view.first,
                            anchor,
                            view.width,
                            &view.query,
                        );
                    } else {
                        renderer.draw_palette(
                            &mut verts,
                            px.width as usize,
                            px.height as usize,
                            &view.query,
                            &view.rows,
                            view.sel,
                            view.tab,
                        );
                    }
                }
                if let Some((names, previews, sel)) = &posh_view {
                    renderer.draw_posh(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        names,
                        previews,
                        *sel,
                    );
                }
                // The cards come after the palette, as they do for the keys: a
                // failed SFTP step reopens the list and says why over it.
                renderer.clear_card_buttons();
                let link_card = self.blocked_link.is_some();
                let card = if link_card {
                    Some(input::CardKind::Link)
                } else if self.pending_paste.is_some() {
                    Some(input::CardKind::Paste)
                } else {
                    ask_card.then_some(input::CardKind::Ask)
                };
                let now = Instant::now();
                let was = self.card_shown;
                self.card_shown = input::card_shown(was, card, now);
                if card == Some(input::CardKind::Ask) && self.card_shown != was {
                    self.asks.wait_again(now); // only now can it be read
                }
                if let Some(p) = &self.pending_paste {
                    let (preview, heading, hint) = if p.editing {
                        // The edit cursor sits at the end: show the tail of
                        // the wrapped text so the change stays visible.
                        let mut rows = card_preview(PendingKind::Command, &p.text);
                        if rows.len() > LUA_CARD_ROWS {
                            rows = rows.split_off(rows.len() - LUA_CARD_ROWS);
                        }
                        if let Some(last) = rows.last_mut() {
                            last.push('▌');
                        }
                        (
                            rows,
                            Some(tr("تحرير قبل الإرسال", "Edit before sending")),
                            Some(tr(
                                "Enter إرسال · Esc رجوع · Shift+Enter سطر جديد",
                                "Enter send · Esc back · Shift+Enter new line",
                            )),
                        )
                    } else {
                        let all = card_preview(p.kind, &p.text);
                        let preview = if p.kind == PendingKind::ApproveLua {
                            lua_card_window(&all, p.scroll).0
                        } else {
                            all
                        };
                        let heading = p.kind.heading();
                        let hint = p.editable().then(|| {
                            tr(
                                "Enter تأكيد · Esc إلغاء · Ctrl+E تحرير",
                                "Enter confirm · Esc cancel · Ctrl+E edit",
                            )
                        });
                        (preview, heading, hint)
                    };
                    renderer.draw_paste_guard(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        &render::PasteCard {
                            lines: p.lines,
                            chars: p.chars,
                            reason: &p.reason,
                            preview: &preview,
                            heading,
                            hint,
                        },
                    );
                }
                if let Some(block) = &self.blocked_link {
                    // It covers a paste card, whose buttons are out of sight
                    renderer.clear_card_buttons();
                    if block.is_app_error {
                        renderer.draw_app_error(
                            &mut verts,
                            px.width as i32,
                            px.height as i32,
                            &block.reason,
                            &block.shown,
                        );
                    } else {
                        renderer.draw_link_block(
                            &mut verts,
                            px.width as usize,
                            px.height as usize,
                            &block.reason,
                            &block.shown,
                            block.confirm.is_some(),
                        );
                    }
                }
                if let Some(card) = self.asks.card().filter(|_| ask_card) {
                    // over the palette the SFTP browser is in
                    renderer.clear_card_buttons();
                    let (line, preview) = card.text();
                    renderer.draw_paste_guard(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        &render::PasteCard {
                            lines: 0,
                            chars: 0,
                            reason: &line,
                            preview: &preview,
                            heading: Some(&card.title()),
                            hint: None,
                        },
                    );
                }
                if let Some(msg) = &close_msg {
                    renderer.draw_close_guard(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        msg,
                        can_keep,
                    );
                }
                // Phase 3: the hover tooltip is topmost — after every overlay.
                // Nothing may re-show it by itself: the pointer has not moved.
                if tip_covered {
                    renderer.tip = None;
                }
                renderer.draw_tip(&mut verts, px.width as usize, px.height as usize);
                renderer.use_ui_metrics(false);
            }
            // renderer still warming up on its thread: clear-only dark frame
            _ => {}
        }
        if let (Some(notice), Some(renderer)) = (&config_notice, self.renderer.as_mut()) {
            renderer.use_ui_metrics(true);
            renderer.draw_config_notice(
                &mut verts,
                px.width as i32,
                px.height as i32,
                &notice.text,
                notice.until.is_none(),
            );
            renderer.use_ui_metrics(false);
        }
        // the IME candidate window sits at the focused cursor. After the
        // IME context is rebuilt the same box has to be sent again.
        let spot = self.renderer.as_ref().and_then(|r| r.ime_spot);
        if let Some((x, y, w, h)) = keyroute::ime_area_due(self.ime_spot, spot, self.ime_area_reset)
        {
            window.set_ime_cursor_area(
                PhysicalPosition::new(x, y),
                winit::dpi::PhysicalSize::new(w.max(1) as u32, h.max(1) as u32),
            );
            self.ime_spot = Some((x, y, w, h));
            self.ime_area_reset = false;
        }
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.trail_frame_done();
        }
        let Some(gpu) = self.gpu.as_mut() else {
            self.frame_verts = verts;
            self.frame_sprites = sprites;
            return;
        };
        // During a Windows resize, the live client size can advance ahead of
        // Resized events. Use the same size for geometry and the swapchain.
        let surface_resized = gpu.resize(px.width, px.height);
        if surface_resized {
            self.last_frame_size = None;
        }
        // new glyphs were rasterized this frame: sync the atlas texture
        let mut heal = false;
        let mut atlas_changed = false;
        if let Some(renderer) = self.renderer.as_mut() {
            atlas_changed |= gpu.upload_atlas(&mut renderer.atlas);
            // an atlas reset mid-frame leaves earlier quads with stale uvs:
            // one more redraw re-emits everything from the fresh atlas
            heal = renderer.atlas.generation != self.atlas_generation;
            if heal {
                gpu.redraw_whole();
            }
            self.atlas_generation = renderer.atlas.generation;
        }
        // BAYAN_ATLAS_STRESS: shape a big spread of unique glyphs before the
        // first present, forcing a page grow — proves the array texture path
        // draws page-1 glyphs without corrupting page 0 (no input injection).
        if dev_hook("BAYAN_ATLAS_STRESS").is_some() {
            if let Some(r) = self.renderer.as_mut() {
                // persistent overlay (re-emitted every frame) so the second
                // atlas page's glyphs stay on screen for verification
                r.stress_atlas(&mut verts, px.width as usize, px.height as usize);
                atlas_changed |= gpu.upload_atlas(&mut r.atlas);
            }
        }
        // differential redraw: an identical quad set + unchanged atlas means
        // the frame is pixel-for-pixel the last one — skip the submit. (An
        // atlas upload this frame always redraws; so does a heal.)
        let frame_bytes = bytemuck::cast_slice::<gpu::Vertex, u8>(&verts);
        let mut extended = Vec::new();
        let frame_key: &[u8] = if sprites.is_empty() {
            frame_bytes
        } else {
            extended.extend_from_slice(frame_bytes);
            for sprite in &sprites {
                extended.extend_from_slice(&sprite.cookie.to_le_bytes());
                extended.extend_from_slice(bytemuck::cast_slice(&sprite.verts));
            }
            &extended
        };
        let unchanged = frame_unchanged(
            self.last_frame_size == Some(px),
            &self.last_frame,
            frame_key,
            atlas_changed || heal,
        );
        if unchanged {
            self.frame_verts = verts;
            self.frame_sprites = sprites;
            return;
        }
        // before the renderer the window is already the theme's colour
        let bg = self
            .renderer
            .as_ref()
            .map_or_else(|| render::resolved_colors(&self.config).bg, |r| r.bg);
        let quads: Vec<gpu::ImageQuad<'_>> = sprites
            .iter()
            .map(|sprite| gpu::ImageQuad {
                cookie: sprite.cookie,
                width: sprite.width,
                height: sprite.height,
                rgba: &sprite.rgba,
                verts: &sprite.verts,
            })
            .collect();
        // GDI has nowhere to draw while a window is hidden, so the first
        // picture needs the window shown first: cloaked, until it is there.
        #[cfg(windows)]
        let cloaked = if !self.first_frame && gpu.is_software() {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            match window.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => {
                    let hwnd = h.hwnd.get() as _;
                    screen::cloak(hwnd, true);
                    window.set_visible(true);
                    Some(hwnd)
                }
                _ => None,
            }
        } else {
            None
        };
        let rendered = {
            let _span = crate::prof::span(1);
            gpu.render(
                &verts,
                &quads,
                self.renderer.as_ref().map_or(&[], |r| &r.atlas.pages),
                bg,
                self.renderer.as_ref().map_or(255, |r| r.content_alpha),
            )
        };
        // `quads` holds references into `sprites`; end that borrow before the
        // scratch buffers move back into `self`.
        drop(quads);
        #[cfg(windows)]
        if let Some(hwnd) = cloaked {
            screen::cloak(hwnd, false);
        }
        if self.gpu.as_ref().is_some_and(screen::Screen::is_dead) {
            self.frame_verts = verts;
            self.frame_sprites = sprites;
            self.replace_lost_gpu();
            return;
        }
        if !rendered {
            // Retry once after reconfiguring, without spinning on occlusion.
            // `request_redraw` no-ops while the window is not showing, so a
            // surface that comes back occluded does not schedule another entry.
            self.last_frame_size = None;
            self.frame_verts = verts;
            self.frame_sprites = sprites;
            let lost = self.gpu.as_mut().is_some_and(|g| g.take_lost());
            if surface_resized || heal || lost {
                self.request_redraw();
            }
            return;
        }
        crate::prof::frame_presented();
        crate::prof::note_present();
        if let Some(screen::Screen::Gpu(gpu)) = self.gpu.as_ref() {
            static ONCE: std::sync::Once = std::sync::Once::new();
            if dev_hook("BAYAN_LOSE_GPU").is_some() && !ONCE.is_completed() {
                ONCE.call_once(|| gpu.lose());
                self.request_redraw();
            }
        }
        if self.gpu.as_mut().is_some_and(|g| g.take_gpu_request()) {
            self.warm_gpu = Some(warm_gpu(self.proxy.clone()));
        }
        self.last_frame.clear();
        self.last_frame.extend_from_slice(frame_key);
        self.last_frame_size = Some(px);
        if heal {
            // this frame's early quads were stale; the next one replaces them
            if let Some(gpu) = self.gpu.as_mut() {
                gpu.redraw_whole();
            }
        }
        self.frame_verts = verts;
        self.frame_sprites = sprites;
        if heal {
            self.request_redraw();
        }
        if !self.first_frame {
            self.first_frame = true;
            window.set_visible(true);
            // ShowWindow can deliver a paint before it returns. That paint
            // must not latch "hidden" from the pre-show visibility bit.
            self.hidden.set(false);
            // winit reapplies ITS OWN style flags on visibility changes,
            // wiping the layered bit — restore the configured alpha after
            self.apply_opacity();
            crate::prof::mark("first frame presented");
        }
    }

    /// How often a flooding pane is read: every other frame's worth for the
    /// tab on screen, and as often as a tab-bar dot needs for the others.
    fn look_every(&self, id: u64) -> std::time::Duration {
        let seen = self.shown() && self.pane_on_active_tab(id);
        std::time::Duration::from_millis(if seen { 8 } else { 50 })
    }

    /// Read the flooding panes whose time has come, or the pane `id` at once
    /// because it is about to report something that follows its output. Returns when
    /// the next is due.
    fn look_at_floods(&mut self, id: Option<u64>) -> Option<Instant> {
        let now = Instant::now();
        let due: Vec<u64> = self
            .tabs
            .iter()
            .flat_map(|t| &t.panes)
            .filter(|p| match id {
                Some(id) => p.id == id && p.session.look_again_at().is_some(),
                None => p.session.look_again_at().is_some_and(|at| now >= at),
            })
            .map(|p| p.id)
            .collect();
        for id in due {
            let every = self.look_every(id);
            let Some((ti, pi)) = self.find_pane(id) else {
                continue;
            };
            if self.tabs[ti].panes[pi].session.look_again(now, every) {
                if let Some(fix) = self.spell_fix.as_mut().filter(|fix| fix.pane == id) {
                    fix.output(Instant::now());
                }
                self.bump_reader();
                self.wakeup(id);
            }
        }
        self.tabs
            .iter()
            .flat_map(|t| &t.panes)
            .filter_map(|p| p.session.look_again_at())
            .min()
    }

    /// New output on a pane. A live wheel or a touch still inside [`scroll::WHEEL_MS`]
    /// is kept; only a stale fraction at the bottom is dropped.
    fn wakeup(&mut self, id: u64) {
        self.link_cache.invalidate_pane(id);
        // The row that was hovered may have moved. Drop the tooltip
        // and the click target together, or they can disagree.
        if self.link_hover.as_ref().is_some_and(|h| h.pane_id == id) {
            self.clear_link_hover();
        }
        if !self.first_output {
            self.first_output = true;
            self.restart_blink();
            crate::prof::mark("first pty output");
        }
        if let Some((ti, pi)) = self.find_pane(id) {
            let now = Instant::now();
            self.tabs[ti].panes[pi].last_output = Some(now);
            self.last_pty = Some(now);
            if self.focused_pane_id() == Some(id) {
                self.side.output(now);
            }
            // One read of the new lines feeds both captured build issues and
            // the notify-only triggers. The cursor advances even with no
            // triggers, so a later config reload starts at today's output.
            let (new_text, captured) = {
                let pane = &mut self.tabs[ti].panes[pi];
                let text = pane.session.new_output();
                let captured = issues::capture(&text);
                for issue in &captured {
                    if !pane.issues.iter().any(|seen| seen.key() == issue.key()) {
                        pane.issues.push(issue.clone());
                    }
                }
                if pane.issues.len() > issues::CAP {
                    let drop = pane.issues.len() - issues::CAP;
                    pane.issues.drain(..drop);
                }
                (text, captured)
            };
            if !captured.is_empty() {
                self.request_redraw();
            }
            if !self.triggers.is_empty() {
                for (action, line) in self.triggers.fire_text(&new_text, now) {
                    match action {
                        trigger::TriggerAction::Toast => {
                            let body = link::preview(line.trim(), 200);
                            self.toast_from_pty(tr("بيان — مُشغِّل", "Bayan — trigger"), &body);
                        }
                        trigger::TriggerAction::Bell => {
                            let _ = self.proxy.send_event(UserEvent::Bell(id));
                        }
                    }
                }
            }
            let f = self.tabs[ti].panes[pi].session.scroll_facts();
            let (alt, following) = (f.alt, f.offset == 0);
            // The password prompt sits on the cursor's own line, which the
            // completed-lines scan above never returns. Alt-screen TUIs are
            // exempt: an editor showing "password:" is not a prompt.
            let locked = !alt
                && passlock::asks_password(&self.tabs[ti].panes[pi].session.cursor_line_text());
            if self.tabs[ti].panes[pi].pass_lock != locked {
                self.tabs[ti].panes[pi].pass_lock = locked;
                self.request_redraw();
            }
            let was_alt = self.alt_seen.insert(id, alt).unwrap_or(false);
            scroll::apply_alt_screen(&mut self.smooth, id, was_alt, alt);
            scroll::apply_output(&mut self.smooth, id, following, now);
            let ris = self.tabs[ti].panes[pi].session.take_ris();
            if ris {
                self.mouse.note_ris(id);
            }
        }
        // the chunk may have enabled focus reporting; tell the
        // program whether the window is looking at it
        self.sync_focus(None);
        // The grid is already updated. Paint only the tab that is on
        // screen, and not at all while the window itself is hidden:
        // a deferred frame is drawn once on restore. A background tab
        // while the window is up leaves the busy-dot pulse to repaint
        // the tab bar; this chunk does not.
        let on_screen = self.pane_on_active_tab(id);
        match gate_paint(self.shown(), on_screen) {
            // A frame that costs a lot here is followed by a rest; the
            // held-back one is drawn from `about_to_wait`.
            PaintGate::Redraw => {
                if self.pace.output(Instant::now(), self.last_input) {
                    self.request_redraw();
                }
            }
            PaintGate::Defer => {
                // The active tab is what the screen reader speaks. Publish
                // without entering `redraw`, so a hidden window still
                // announces and a minimized one does not present. The
                // restore path paints when the window is showing again.
                if on_screen {
                    self.publish_reader();
                }
            }
            PaintGate::Skip => {}
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        // hidden until the GPU presents the first dark frame (~0.4s): a
        // fully-drawn window appearing beats a white flash while DX12 warms up.
        // BAYAN_SHOW_NOW shows it as soon as the accessibility adapter exists.
        // AccessKit panics if the adapter is created on an already-visible window.
        let show_now = dev_hook("BAYAN_SHOW_NOW").is_some();
        // The exe's embedded resource covers Explorer, but the title bar,
        // the taskbar and Alt-Tab read the WINDOW's icons, which winit only
        // sets if we hand it pixels.
        let letter = icon::Letter::of(lang::get());
        let (small_px, big_px) = icon::sizes();
        // M24: no OS title bar. The tab strip IS the title bar, so the
        // window carries one row of chrome instead of two. We draw the
        // caption buttons and handle drag/resize ourselves below.
        let mut attrs = Window::default_attributes()
            .with_decorations(false)
            // narrower than this the bar has no room for a tab
            .with_min_inner_size(LogicalSize::new(360.0, 120.0));
        // UI/UX 2a/2b: per-pixel transparency is a CREATION-time decision.
        // With a redirection bitmap the composition visual blends against
        // an opaque surface, and flipping WS_EX_NOREDIRECTIONBITMAP after
        // the first show yields an invisible window (verified spike). So a
        // config that starts below 100% opacity creates the HWND without
        // one; 100% keeps the historical opaque path (and PrintWindow).
        let transparent = self.config.opacity_level() < 1.0;
        self.composition_transparent = transparent;
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs = attrs
                .with_undecorated_shadow(true)
                .with_taskbar_icon(letter.window_icon(big_px));
            if transparent {
                attrs = attrs.with_no_redirection_bitmap(true);
            }
        }
        attrs = attrs
            .with_title(elevate::window_title(self.elevated))
            .with_window_icon(letter.window_icon(small_px))
            .with_visible(false);
        // #19: a configured startup grid sizes the fresh window; yesterday's
        // rectangle (below) still wins when it is on a connected monitor.
        let (default_w, default_h) = self
            .config
            .startup_window_logical()
            .unwrap_or((1100.0, 700.0));
        attrs = attrs.with_inner_size(LogicalSize::new(default_w, default_h));
        // yesterday's rectangle, if it is still on a connected monitor
        let monitors: Vec<(i32, i32, u32, u32)> = el
            .available_monitors()
            .map(|m| {
                let (p, s) = (m.position(), m.size());
                (p.x, p.y, s.width, s.height)
            })
            .collect();
        let work = monitor_work_areas(&monitors);
        let scale = el
            .primary_monitor()
            .map(|m| m.scale_factor())
            .unwrap_or(1.0) as f32;
        if let Some(g) = load_saved_state().and_then(|s| s.window) {
            let g = clamp_geometry(g, &work, scale);
            if geometry_on_screen(g, &work) {
                attrs = attrs
                    .with_position(winit::dpi::PhysicalPosition::new(g.x, g.y))
                    .with_inner_size(winit::dpi::PhysicalSize::new(g.w, g.h))
                    .with_maximized(g.maximized);
                self.normal_geom = Some(WindowGeom {
                    maximized: false,
                    ..g
                });
            }
        }
        // `--maximized` wins over the saved state. `normal_geom` above is
        // untouched, so "restore down" still lands on yesterday's rectangle.
        // Absent the CLI flag, `startup_mode` supplies the default.
        let startup = self.config.startup_mode();
        if self.start_maximized || startup == config::StartupMode::Maximized {
            attrs = attrs.with_maximized(true);
        }
        let startup_fullscreen =
            !self.start_maximized && startup == config::StartupMode::Fullscreen;
        let window = match el.create_window(attrs) {
            Ok(window) => Arc::new(window),
            Err(error) => {
                self.startup_error = Some(format!("Could not create the window: {error}"));
                el.exit();
                return;
            }
        };
        crate::prof::mark("window created");
        // Windows places a new window without asking whether it fits: at 150%
        // on a full HD screen its last rows were behind the taskbar.
        if self.normal_geom.is_none() && !window.is_maximized() {
            let size = window.inner_size();
            let at = window.outer_position().unwrap_or_default();
            let scale = window.scale_factor() as f32;
            let placed = WindowGeom {
                x: at.x,
                y: at.y,
                w: size.width,
                h: size.height,
                maximized: false,
                scale,
            };
            let g = clamp_geometry(placed, &work, scale);
            if (g.w, g.h) != (placed.w, placed.h) {
                let _ = window.request_inner_size(winit::dpi::PhysicalSize::new(g.w, g.h));
            }
            if (g.x, g.y) != (placed.x, placed.y) {
                window.set_outer_position(winit::dpi::PhysicalPosition::new(g.x, g.y));
            }
        }
        // Before the first show: a reader that connects later is answered
        // from the UI thread, and nothing is built until then.
        self.reader = Some(accesskit_winit::Adapter::with_event_loop_proxy(
            el,
            &window,
            self.proxy.clone(),
        ));
        if show_now && !transparent {
            window.set_visible(true);
        }
        // winit turns the IME off on every new window: CJK input, the
        // emoji panel (Win+.) and dictation (Win+H) need it on
        window.set_ime_allowed(true);
        let px = window.inner_size();
        self.window = Some(window.clone());
        // An opaque window is drawn by the processor until that is too slow
        // (`screen`). One made for transparency waits for the GPU here, and so
        // does one told to use it.
        #[cfg(windows)]
        if self.warm_gpu.is_none() {
            let wake = self.config.fast_screen().then(|| self.proxy.clone());
            self.gpu = self.hwnd().map(|h| {
                screen::Screen::Software(Box::new(screen::Software::new(
                    h, px.width, px.height, wake,
                )))
            });
        }
        if self.gpu.is_none() {
            let warm = self.warm_gpu.take().and_then(|rx| rx.recv().ok().flatten());
            let gpu = match gpu::Gpu::new(window.clone(), px.width, px.height, transparent, warm) {
                Ok(gpu) => gpu,
                Err(error) => {
                    self.startup_error = Some(format!("Could not initialize graphics: {error}"));
                    el.exit();
                    return;
                }
            };
            // the composition surface is configured: only now may a transparent
            // window show, or DWM binds no visual and the window stays invisible
            if show_now && transparent {
                window.set_visible(true);
            }
            self.gpu = Some(screen::Screen::Gpu(Box::new(gpu)));
        }
        crate::prof::mark("screen ready");
        self.report_config_load_error();
        self.apply_admin_notice();
        self.report_lua_errors();
        self.show_next_lua_card();
        self.apply_opacity(); // the configured window alpha, from frame one
        self.apply_window_frame();
        // `startup_mode = fullscreen` opens borderless on this monitor; F11
        // toggles it back. `always_on_top` is live from the first frame.
        if startup_fullscreen {
            window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        }
        self.apply_always_on_top();
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            // the tray icon: toast anchor + summon target
            if !toast::init(h, letter) {
                eprintln!("bayan: tray icon registration failed — no toasts");
            }
            install_a11y_watch(h);
            if let Ok(exe) = std::env::current_exe() {
                if let Ok(path) = cli::exe_display(&exe) {
                    let app_id = jumplist::app_user_model_id(&path);
                    if let Err(error) = jumplist::set_window_app_id(h, &app_id) {
                        eprintln!("bayan: window AppUserModelID: {error}");
                    }
                }
            }
        }
        // The renderer build runs on its own thread and is what the first
        // text waits for, so it starts before the frame below.
        //
        // The installed-font scan is the documented cosmic-text startup cost
        // (pop-os/cosmic-text#247). `fonts::prewarm` started it before the
        // event loop; the renderer collects it off the UI thread and is
        // swapped in when it's ready
        self.rebuild_renderer();
        // first frame NOW: a dark window on screen beats a frozen launcher.
        // The shell and the font system warm up behind it, in parallel.
        self.redraw();
        self.start_sessions();
        // the quake hotkey (Ctrl+Alt+`): a null-hwnd registration posts
        // WM_HOTKEY to this thread's queue, where the msg hook catches it
        // SAFETY: a null hwnd is the documented way to have WM_HOTKEY posted
        // to this thread's queue; the rest are plain integers. A chord another
        // program owns makes it return 0, which is ignored.
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                RegisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, VK_OEM_3,
            };
            RegisterHotKey(
                std::ptr::null_mut(),
                QUAKE_ID as i32,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_OEM_3 as u32,
            );
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::GpuWarm => self.raise_gpu(),
            // drawn even if nothing changed: this frame moves to the card, so
            // the next key does not wait for the move
            UserEvent::CardReady => {
                self.last_frame_size = None;
                if self.shown() {
                    self.redraw();
                }
            }
            UserEvent::ShellProfiles(profiles) => {
                self.set_detected_shells(profiles);
            }
            UserEvent::Ask(question) => {
                if self.asks.arrive(question, Instant::now()) {
                    let title = self.asks.card().map(askpass::Card::title);
                    if let Some(title) = title.filter(|_| !self.window_focused()) {
                        self.toast_from_pty(tr("بيان — SSH", "Bayan — SSH"), &title);
                    }
                    self.request_redraw();
                }
            }
            UserEvent::Sftp(reply) => self.sftp_reply(reply),
            UserEvent::ProjectSearch { gen, batch } => self.apply_project_batch(gen, batch),
            UserEvent::Ctl { line, tx } => {
                let response = if self.config.control_api_on() {
                    self.ctl_handle(&line, el)
                } else {
                    ctl::error_response("control_api is off")
                };
                let _ = tx.send(response);
            }
            UserEvent::ForwardExit(gone, said) => {
                // a manual stop removed the run already: this is an
                // unexpected end (a refused bind exits too)
                let ended = |r: &ForwardRun| std::sync::Arc::as_ptr(&r.child) == gone.as_ptr();
                if let Some(pos) = self.forwards.iter().position(ended) {
                    let run = self.forwards.remove(pos);
                    let spec = run.spec.clone();
                    if let Ok(mut c) = run.child.lock() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                    let ask = run.ask.as_ref().map_or(0, |a| a.id);
                    drop(run); // the tree before its question, as in stop_forward
                    if self.end_ask(ask, false) {
                        return; // the user said no to its question
                    }
                    let mut text = format!(
                        "{}: {}",
                        tr("انتهى التحويل", "Forward ended"),
                        forwards::label(&spec)
                    );
                    if let Some(why) = forwards::reason(&said) {
                        text.push('\n');
                        text.push_str(&link::preview(why, 160));
                    }
                    self.toast_from_pty(tr("بيان — SSH", "Bayan — SSH"), &text);
                    self.request_redraw();
                }
            }
            UserEvent::Wakeup(id) => {
                let every = self.look_every(id);
                if let Some((ti, pi)) = self.find_pane(id) {
                    self.tabs[ti].panes[pi].session.look(Instant::now(), every);
                }
                self.bump_reader();
                self.wakeup(id);
            }
            UserEvent::PtyWrite(id, text) => {
                if let Some((ti, pi)) = self.find_pane(id) {
                    self.tabs[ti].panes[pi].session.write(text.as_bytes());
                }
            }
            UserEvent::PtyWriteFailed(id, error) => {
                if let Some((ti, pi)) = self.find_pane(id) {
                    // one report per failure burst; re-arm only once shown
                    self.tabs[ti].panes[pi].session.write_error_shown();
                    // a pane that outlived its program has nobody to type to
                    if self.tabs[ti].panes[pi].ended.is_none() {
                        self.report_error(tr("تعذر إرسال الإدخال", "Could not send input"), &error);
                    }
                }
            }
            UserEvent::LogFailed(_, error) => {
                self.report_error(
                    tr("توقف التسجيل في الملف", "Logging to the file stopped"),
                    &error,
                );
            }
            UserEvent::ClipboardLoad(id, kind) => self.request_clipboard_read(id, kind),
            UserEvent::ClipboardSet(id, text) => {
                // has_focus, not the startup value of self.focused: that flag
                // begins false and only tracks Focused events, which can lag
                // the real window state (and used to begin as true).
                let window_focused = self.window.as_ref().is_some_and(|w| w.has_focus());
                if term::allow_osc52_write(
                    self.config.osc52_copy_enabled(),
                    window_focused,
                    self.osc52_pane_is_focused(id),
                ) {
                    self.set_clipboard(text);
                }
            }
            UserEvent::Bell(id) => {
                // Terminal output does not run Lua. The helper's result is empty.
                let _ = lua_host::plugin_sends_from_pty(
                    &self.lua_plugins,
                    &lua_host::PtyFacts {
                        bell: true,
                        ..lua_host::PtyFacts::default()
                    },
                );
                // the cockpit signal: a pane you're NOT looking at wants you
                let mode = self.config.bell_mode();
                if mode == config::BellMode::Silent {
                    return;
                }
                if let Some((ti, _)) = self.find_pane(id) {
                    let background = ti != self.active;
                    if background {
                        self.tabs[ti].attention = true;
                        // Hidden/minimized/occluded: no winit redraw. The
                        // attention flag above is what restore will draw.
                        self.request_redraw();
                    }
                    // sound only when you could have missed it: another tab,
                    // or the window itself is unfocused
                    if mode == config::BellMode::Sound && (background || !self.focused) {
                        beep();
                    }
                    // the window is unfocused: a dot nobody can see is no
                    // alert. A toast, like a finished command gets (Claude
                    // Code with preferredNotifChannel=terminal_bell rings
                    // exactly this bell when it needs an approval).
                    if !self.focused && self.config.notifications_on() {
                        let body = self.tabs[ti].label();
                        self.toast_from_pty(tr("بيان — تنبيه", "Bayan — alert"), &body);
                        if let Some(w) = &self.window {
                            w.request_user_attention(Some(
                                winit::window::UserAttentionType::Informational,
                            ));
                        }
                    }
                }
            }
            UserEvent::Notify(id, title, body) => {
                // an explicit ask (OSC 9 / 777 / 99): the program decided
                // this deserves attention, so the only question is whether
                // the user is already looking — same rule as the bell
                if let Some((ti, _)) = self.find_pane(id) {
                    let background = ti != self.active;
                    if background {
                        self.tabs[ti].attention = true;
                    }
                    // NEW-01: any output can carry these (ssh, `cat`, an
                    // install script), so the toast is opt-in, and its
                    // title is always Bayan's own — the program's text is
                    // sanitized by the scanner and lives in the body only
                    if (background || !self.focused) && self.config.osc_notify_on() {
                        let (title, body) = toast::pty_toast(&self.tabs[ti].label(), &title, &body);
                        self.toast_from_pty(&title, &body);
                        if !self.focused {
                            if let Some(w) = &self.window {
                                w.request_user_attention(Some(
                                    winit::window::UserAttentionType::Informational,
                                ));
                            }
                        }
                    }
                    self.request_redraw();
                }
            }
            UserEvent::Progress(id, p) => {
                // only on a real change: a prompt clears progress, and
                // prompts arrive constantly — redrawing for each one would
                // churn the frame state M14's differential redraw relies on
                if let Some((ti, pi)) = self.find_pane(id) {
                    if self.tabs[ti].panes[pi].progress != p {
                        self.tabs[ti].panes[pi].progress = p;
                        // The tab bar draws it. A hidden window defers the paint.
                        self.request_redraw();
                    }
                }
            }
            UserEvent::Status(id, status) => {
                if let Some((ti, pi)) = self.find_pane(id) {
                    let state = |s: &Option<status::Summary>| s.as_ref().map(|s| s.state);
                    let pane = &mut self.tabs[ti].panes[pi];
                    let news = status_news(state(&pane.status), state(&status));
                    pane.status = status;
                    if news != StatusNews::Nothing && ti != self.active {
                        self.tabs[ti].attention = true;
                    }
                    if news != StatusNews::Nothing && !self.focused {
                        if let Some(w) = &self.window {
                            w.request_user_attention(Some(
                                winit::window::UserAttentionType::Informational,
                            ));
                        }
                    }
                    // Bayan's sentence and the tab's own name: what the
                    // program wrote stays in the cockpit (NEW-01)
                    if news == StatusNews::Waiting
                        && !self.focused
                        && self.config.notifications_on()
                    {
                        let body = self.tabs[ti].label();
                        self.toast_from_pty(status::waiting(), &body);
                    }
                    self.request_redraw();
                }
            }
            UserEvent::CommandFinished(id, ok) => {
                self.look_at_floods(Some(id));
                // a long command ended while nobody was looking: flash the
                // taskbar + the amber tab dot, and (M19) a native toast
                // when the whole WINDOW is unfocused — a background tab
                // while you're looking is the dot's job, not a popup's
                if let Some((ti, _)) = self.find_pane(id) {
                    if !self.focused || ti != self.active {
                        self.tabs[ti].attention = true;
                        if let Some(w) = &self.window {
                            w.request_user_attention(Some(
                                winit::window::UserAttentionType::Informational,
                            ));
                        }
                        if self.config.notifications_on() && !self.focused {
                            let title = ok.title();
                            let body = self.tabs[ti].label();
                            self.toast_from_pty(title, &body);
                        }
                        // Attention and the toast are already recorded. The
                        // paint waits if the window is not showing.
                        self.request_redraw();
                    }
                }
            }
            UserEvent::Cwd(id, cwd) => {
                if self.focused_pane_id() == Some(id) {
                    self.side.now(Instant::now());
                }
                // A directory change is one visit. A prompt that re-reports
                // the same folder is not: otherwise every Enter would rank
                // the current folder higher by typing alone.
                if !self.elevated && self.frecency_last.as_deref() != Some(cwd.as_str()) {
                    self.frecency.visit(&cwd, unix_now());
                    self.frecency_last = Some(cwd.clone());
                }
                let _ = lua_host::plugin_sends_from_pty(
                    &self.lua_plugins,
                    &lua_host::PtyFacts {
                        cwd: Some(cwd.clone()),
                        title: Some(cwd.clone()),
                        ..lua_host::PtyFacts::default()
                    },
                );
                let base = cwd.rsplit(['\\', '/']).next().unwrap_or(&cwd).to_string();
                if let Some((ti, pi)) = self.find_pane(id) {
                    // #24: only "dir" mode names the tab after the focused
                    // pane's directory; command/shell titles are cwd-independent.
                    if self.tabs[ti].focused == pi
                        && self.config.tab_title_mode() == config::TabTitleMode::Dir
                    {
                        self.tabs[ti].title = base;
                    }
                }
                self.request_redraw(); // tab title; deferred while the window is hidden
            }
            UserEvent::RendererReady(r) => {
                crate::prof::mark("renderer ready");
                // The build cloned the config when it started. A theme
                // signal during that build has a newer sample; paint it.
                let mut r = *r;
                // a change made in the settings can rebuild the renderer
                // under them: they stay on their page, where they were
                if let Some(old) = self.renderer.as_ref() {
                    r.settings_page = old.settings_page;
                    r.settings_scroll = old.settings_scroll;
                }
                let colors = render::resolved_colors(&self.config);
                r.set_colors(colors.bg, colors.fg, colors.palette);
                // UI/UX 2a: a rebuilt renderer must keep the content alpha
                r.content_alpha = if self.composition_transparent {
                    (self.config.opacity_level() * 255.0).round() as u8
                } else {
                    255
                };
                term::set_query_colors(r.query_colors());
                if self.renderer.is_none() {
                    // the first frame that can draw a cursor at all
                    self.restart_blink();
                }
                self.renderer = Some(r);
                if let Some(gpu) = self.gpu.as_mut() {
                    // the same slots of a new atlas hold other glyphs
                    gpu.redraw_whole();
                }
                self.renderer_building = false;
                self.apply_window_frame();
                // now that cell metrics exist, snap every pane to its rect
                self.relayout_active();
                // A reload, a zoom, or an accessibility change that arrived
                // while this build ran is not in the renderer we just
                // installed. Start the next one from what the session wants
                // now.
                if self.config_build.finish(self.font_delta) || self.a11y != self.inflight_a11y {
                    self.rebuild_renderer();
                }
                if let Some(text) = self.debug_paste.take() {
                    self.debug_right_click_paste(text);
                }
                self.debug_open_menu();
                self.request_redraw();
            }
            UserEvent::Exit(id) => {
                self.look_at_floods(Some(id));
                self.pane_ended(id, el);
            }
            UserEvent::PoshPreview(generation, i, preview) => {
                if let Some(p) = self.posh.as_mut() {
                    if p.generation == generation && i < p.previews.len() {
                        p.previews[i] = preview;
                        self.request_redraw();
                    }
                }
            }
            UserEvent::PoshDropped(generation, dropped) => {
                let again = self.posh.as_mut().is_some_and(|p| {
                    if p.generation != generation {
                        return false;
                    }
                    let sel = p.sel;
                    let arrived: Vec<bool> = p.previews.iter().map(Option::is_some).collect();
                    release_dropped_posh(&mut p.asked, &arrived, &dropped, sel)
                });
                if again {
                    // the arrow is already on a row this burst did not run
                    self.request_posh_preview();
                }
            }
            UserEvent::Side(reply) => self.side_answered(reply),
            UserEvent::Git(reply) => self.git_answered(reply),
            UserEvent::Picture(pane, saved) => self.picture_saved(pane, saved),
            UserEvent::Spelled(word, verdict) => {
                if self.speller.answered(word, verdict) {
                    self.request_redraw();
                }
            }
            UserEvent::LinkFailed { reason, shown } => {
                self.blocked_link = Some(BlockedLink {
                    reason,
                    shown: link::preview(&shown, 160),
                    confirm: None,
                    is_app_error: false,
                });
                self.clear_link_hover();
                self.request_redraw();
            }
            UserEvent::LinkConfirm { path } => {
                self.blocked_link = Some(BlockedLink {
                    reason: tr(
                        "لا يوجد محرّر في Program Files",
                        "No editor under Program Files",
                    )
                    .to_string(),
                    shown: path.clone(),
                    confirm: Some(link::ConfirmOpen::RevealOnly(path)),
                    is_app_error: false,
                });
                self.clear_link_hover();
                self.request_redraw();
            }
            UserEvent::ConfigReloaded(msg) => self.apply_config_reload(msg),
            UserEvent::AccessKit(event) => match event.window_event {
                accesskit_winit::WindowEvent::InitialTreeRequested => {
                    // The next consider must build even if the stamp matches
                    // a tree we never managed to send.
                    crate::prof::mark("accessibility client");
                    self.reader_seen_client = true;
                    self.reader_pace = screen_reader::TreePace::default();
                    self.publish_reader();
                }
                accesskit_winit::WindowEvent::AccessibilityDeactivated => {
                    // Windows does not deliver this. Other backends do,
                    // and then the redraw path goes quiet again.
                    self.reader_seen_client = false;
                    self.reader_pace = screen_reader::TreePace::default();
                    self.reader_tree_at = None;
                    self.reader_gate.reset();
                    self.reader_bodies.clear();
                    self.reader_pane = None;
                    self.reader_mark = None;
                    self.reader_mark_ready = false;
                    self.reader_deadline = None;
                    self.reader_live = None;
                    self.reader_cmd.clear();
                }
                accesskit_winit::WindowEvent::ActionRequested(_) => {}
            },
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        // quake toggle: summon Bayan from anywhere / tuck it away again.
        // Hiding latches before the paint schedule below, so this turn
        // does not arm a blink or a busy-dot wake.
        if QUAKE_HIT.swap(false, std::sync::atomic::Ordering::Relaxed) {
            let visible = self
                .window
                .as_ref()
                .is_some_and(|w| w.is_visible().unwrap_or(true));
            if self.focused && visible {
                self.hidden.set(true);
                if let Some(w) = &self.window {
                    w.set_visible(false);
                }
            } else {
                self.reveal_window();
            }
        }
        // a toast/tray click summons (never hides — that's the quake key)
        if SUMMON_HIT.swap(false, std::sync::atomic::Ordering::Relaxed) {
            self.reveal_window();
        }
        #[cfg(windows)]
        self.poll_keep(el);
        // High Contrast or the text-size slider changed. Re-read now; a
        // rebuild applies it on the next frame, without restarting.
        if A11Y_DIRTY.swap(false, std::sync::atomic::Ordering::Relaxed) {
            self.reload_a11y();
        }
        // The minimized probe's background tab, then the latency tap.
        // The pump refreshes last_output before the busy-dot check below.
        self.pump_idle_busy();
        let (tap_send, tap_wake) = self.poll_tap();
        if let Some(backspace) = tap_send {
            self.tap_key(backspace);
            if self.tap.as_ref().is_some_and(|plan| plan.left == 0) {
                crate::prof::mark("tap done");
                self.tap = None;
            }
        }
        let awake = self.follow_awake();
        self.observe_window();
        self.release_minimized_if_restored();
        // Not a paint: triggers and the busy dot follow a hidden pane too.
        let flood_wake = self.look_at_floods(None);
        // Busy dots, blink, smooth scroll, and the scrollbar are paints.
        // None of them are scheduled while the window is not showing, so
        // the loop can Wait. The screen reader is not a paint and still
        // wakes. A background tab's grid is not painted here either; the
        // pulse only refreshes the tab-bar dot, and only while visible.
        let shown = self.shown();
        let background_busy = self
            .tabs
            .iter()
            .enumerate()
            .any(|(i, t)| t.busy(i == self.active));
        let blink = if shown {
            let (blink_on, blink_wake) = self.cursor_blink_state();
            if blink_on != self.blink_drawn_on {
                self.request_redraw();
            }
            blink_wake
        } else {
            None
        };
        let scroll = if shown {
            self.tick_smooth_scroll()
        } else {
            None
        };
        let scrollbar = if shown {
            let tick = self
                .bars
                .tick(self.config.scrollbar.autohide_on(), Instant::now());
            if tick.redraw {
                self.request_redraw();
            }
            tick.wake
        } else {
            None
        };
        let notice = if shown {
            let until = self.config_notice.as_ref().and_then(|notice| notice.until);
            match until {
                Some(until) if Instant::now() >= until => {
                    self.config_notice = None;
                    self.request_redraw();
                    None
                }
                until => until,
            }
        } else {
            None
        };
        // The burst is spoken once the hold elapses, and a stamp that
        // arrived inside the 10 Hz window is published when that window ends.
        let now = Instant::now();
        if self.reader_deadline.is_some_and(|t| now >= t)
            || self.reader_tree_at.is_some_and(|t| now >= t)
        {
            self.publish_reader();
        }
        let reader = match (self.reader_deadline, self.reader_tree_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        // Like the reader's, this one is due with the window hidden too.
        let reader = reader.into_iter().chain(awake).min();
        // Phase 3: a resting hover paints its tip when the delay runs out.
        let tip_due = self
            .renderer
            .as_ref()
            .and_then(|r| r.tip.as_ref())
            .filter(|t| tooltip::wants_frame(t, self.tip_asked, now))
            .map(|t| t.since);
        if tip_due.is_some() {
            self.tip_asked = tip_due;
            self.request_redraw();
        }
        let tooltip = self
            .renderer
            .as_ref()
            .and_then(|r| r.tip.as_ref())
            .filter(|t| !tooltip::visible(t, now))
            .map(|t| t.since + tooltip::DELAY);
        let output = self.pace.due();
        if output.is_some_and(|at| now >= at) {
            self.request_redraw();
        }
        let side = if shown { self.step_side(now) } else { None };
        // The last tab went quiet: one frame takes its dot off.
        if shown && std::mem::replace(&mut self.dot_on, background_busy) && !background_busy {
            self.request_redraw();
        }
        // The countdown ran out: one frame says so.
        let ticking = self.command_timeout_ticking(now);
        if shown && std::mem::replace(&mut self.countdown_on, ticking) && !ticking {
            self.request_redraw();
        }
        let drew_at = self.drew_at;
        let after_frame = |every| drew_at.map_or(now, |at| at + every);
        let plan = plan_idle(
            now,
            BUSY_PULSE,
            WakeInputs {
                shown,
                dot: background_busy.then(|| after_frame(BUSY_PULSE)),
                blink,
                scroll,
                scrollbar,
                notice,
                countdown: ticking.then(|| after_frame(std::time::Duration::from_secs(1))),
                trail: self.renderer.as_ref().and_then(|r| r.trail_deadline(now)),
                reader,
                tooltip,
                output,
                side,
            },
        );
        if plan.pulse_redraw {
            self.request_redraw();
        }
        // The idle pump and the latency tap are not paints: they wake even
        // while the window is hidden, which is what the minimized probe needs.
        let pump_at = if self.idle_busy { self.busy_at } else { None };
        self.debug_spell_step(now);
        if self.debug_complete.is_some()
            && self.command_at_cmd().map(|(typed, _)| typed) == self.debug_complete
        {
            self.debug_complete = None;
            self.complete_command();
        }
        let output_at = self.debug_output_step(now);
        self.step_spell_fix(now);
        let spell_at = self.spell_fix.as_ref().map(spell::Fix::due);
        let tab_at = self.step_tab(now);
        let own = [spell_at, tab_at, output_at];
        let wake = [plan.wake, tap_wake, pump_at, flood_wake]
            .into_iter()
            .chain(own)
            .flatten()
            .min();
        match wake {
            Some(t) => el.set_control_flow(ControlFlow::WaitUntil(t)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let (Some(adapter), Some(window)) = (self.reader.as_mut(), self.window.as_ref()) {
            adapter.process_event(window, &event);
        }
        // Hide-mouse-on-typing: any pointer move brings the cursor back,
        // before a modal can claim the event.
        if matches!(event, WindowEvent::CursorMoved { .. }) && self.config.hide_mouse_on_typing_on()
        {
            if let Some(w) = self.window.as_ref() {
                w.set_cursor_visible(true);
            }
        }
        if self.modal_pointer(&event, el) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => self.request_close(el),
            WindowEvent::Focused(f) => self.focus_changed(f),
            WindowEvent::DroppedFile(path) => self.drop_file(&path),
            WindowEvent::ModifiersChanged(m) => self.modifiers_changed(m.state()),
            WindowEvent::ScaleFactorChanged { .. } => {
                // HiDPI: the window moved to a monitor with another scale.
                // Rebuild cell metrics off-thread; the current renderer keeps
                // painting until RendererReady swaps it in and re-snaps the grid.
                self.rebuild_renderer();
            }
            WindowEvent::Moved(_) => self.track_geometry(),
            WindowEvent::Resized(px) => self.resized(px),
            WindowEvent::CursorMoved { position, .. } => self.cursor_moved(position),
            WindowEvent::CursorLeft { .. } => {
                self.clear_link_hover();
                self.clear_scrollbar_pointer();
                if self.side.hover.take().is_some() {
                    self.request_redraw();
                }
                if let Some(r) = self.renderer.as_mut() {
                    if r.hover_tab.take().is_some() | std::mem::take(&mut r.hover_side_button) {
                        self.request_redraw();
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => self.mouse_input(state, button, el),
            WindowEvent::MouseWheel { delta, .. } => self.mouse_wheel(delta),
            WindowEvent::KeyboardInput { event, .. } => self.key_input(&event, el),
            WindowEvent::Ime(ime) => self.ime_input(ime),
            // winit does not emit this on Windows today. Handle it anyway:
            // a build that starts sending it, and every other backend,
            // must stop painting while the window is covered.
            WindowEvent::Occluded(occluded) => self.set_occluded(occluded),
            // Do not enter `redraw` while the window is not showing. The
            // idle perf gate counts entries to `redraw`; an OS paint of a
            // minimized window has to miss that function entirely.
            WindowEvent::RedrawRequested => {
                // Drop the OS paint while hidden. Restore asks again.
                if self.shown() {
                    let started = Instant::now();
                    self.redraw();
                    let waited = self
                        .gpu
                        .as_ref()
                        .map_or_else(Default::default, |g| g.waited());
                    self.pace.drew(started, Instant::now(), waited);
                }
            }
            WindowEvent::ThemeChanged(theme) => {
                // winit emits this from WM_SETTINGCHANGE only while the
                // window's preferred theme is unset. Do not call set_theme.
                self.on_theme_changed(
                    matches!(theme, winit::window::Theme::Light),
                    theme::read_apps_use_light_theme(),
                );
            }
            _ => {}
        }
    }
}

/// The event `WindowEvent::ThemeChanged` becomes. `registry` is
/// `AppsUseLightTheme`. winit only emits the event while the window's
/// preferred theme is unset, so this function does not take one.
pub(crate) fn theme_event_from(
    winit_light: bool,
    registry: Option<u32>,
) -> theme::SystemThemeEvent {
    match registry {
        Some(value) => theme::SystemThemeEvent::ImmersiveColorSet {
            apps_use_light_theme: Some(value),
        },
        None => theme::SystemThemeEvent::Winit { light: winit_light },
    }
}

/// Focus loss forgets presses that never reached the PTY. The release
/// often goes to whichever window is focused now, so the set would
/// otherwise keep swallowing that physical key forever.
fn blur_forgets_held_keys(focused: bool, held: &mut Vec<winit::keyboard::PhysicalKey>) {
    if !focused {
        held.clear();
    }
}

// Graphics DLL search. The decision and the path checks are in `dll_search`.
pub(crate) use dll_search::harden_dll_search;

#[cfg(windows)]
fn show_error_dialog(
    owner: Option<windows_sys::Win32::Foundation::HWND>,
    title: &str,
    detail: &str,
) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
    let detail: Vec<u16> = detail.encode_utf16().chain(Some(0)).collect();
    // SAFETY: both buffers are NUL-terminated and live for the call.
    unsafe {
        MessageBoxW(
            owner.unwrap_or(std::ptr::null_mut()),
            detail.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(windows)]
fn show_info_dialog(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};

    let title: Vec<u16> = "Bayan".encode_utf16().chain(Some(0)).collect();
    let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    // SAFETY: both buffers are NUL-terminated and live for the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// Help, version, and menu registration have no terminal yet. A console
/// parent (cmd) sees the text; Explorer gets a dialog instead of silence.
fn present(text: &str) {
    if !cli::write_console(text) {
        #[cfg(windows)]
        show_info_dialog(text);
        #[cfg(not(windows))]
        {
            let _ = text;
        }
    }
}

/// What a normal launch carries into the window. The folder is already gated.
struct Startup {
    directory: Option<String>,
    /// Non-elevated `-p`: the name as typed. It is resolved in `run`, after
    /// config.json is loaded, so a custom profile is a valid answer.
    profile_name: Option<String>,
    /// Elevated `-p`: the command the elevated process already resolved from
    /// its own detection. Custom profiles never take part in that path.
    profile_command: Option<String>,
    command: Option<Vec<String>>,
    /// `Some` when `-p` already ran shell detection, so the window does not
    /// detect a second time.
    shells: Option<Vec<shells::Shell>>,
    elevated: bool,
    maximized: bool,
    /// `--new-window`: one fresh tab, whatever the last session held.
    new_window: bool,
}

fn main() -> std::process::ExitCode {
    // Before dispatch, and before any other LoadLibrary this process does.
    // Delay-loaded graphics imports have not been resolved yet.
    harden_dll_search();
    // Before the config is read, so a startup error and a command-line note
    // are in the device's language too. `run` applies the config's choice.
    lang::set(lang::system());
    if let Some(code) = askpass::helper() {
        return code;
    }
    match dispatch() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("bayan: {error}");
            #[cfg(windows)]
            show_error_dialog(None, tr("تعذّر بدء بيان", "Bayan could not run"), &error);
            std::process::ExitCode::FAILURE
        }
    }
}

fn dispatch() -> Result<(), String> {
    // The mux server is this executable started with exactly this one
    // argument. It is not a user-facing flag, so `cli::parse` does not know
    // it, and it never opens a window.
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == "--mux-server") && args.next().is_none() {
        return mux::run_mux_server();
    }
    // Likewise not a user-facing flag: the uninstaller's own.
    #[cfg(windows)]
    if std::env::args_os().skip(1).eq(["--end-kept"]) {
        keep::end_kept();
        return Ok(());
    }
    match cli::parse(std::env::args_os().skip(1))? {
        cli::CliAction::Help => {
            present(cli::HELP);
            Ok(())
        }
        cli::CliAction::Version => {
            present(&format!("bayan {}", env!("CARGO_PKG_VERSION")));
            Ok(())
        }
        cli::CliAction::RegisterContextMenu => {
            context_menu::set_enabled(true)?;
            present(context_menu::REGISTERED_NOTE);
            Ok(())
        }
        cli::CliAction::UnregisterContextMenu => {
            context_menu::set_enabled(false)?;
            present(context_menu::REMOVED_NOTE);
            Ok(())
        }
        cli::CliAction::RegisterTerminalHandoff => {
            handoff::set_enabled(true)?;
            present(handoff::REGISTERED_NOTE);
            Ok(())
        }
        cli::CliAction::UnregisterTerminalHandoff => {
            handoff::set_enabled(false)?;
            present(handoff::REMOVED_NOTE);
            Ok(())
        }
        cli::CliAction::Handoff => handoff::serve(),
        cli::CliAction::Ctl(line) => {
            let (reply, ok) = ctl::ask(&line);
            cli::write_answer(&reply);
            if ok {
                Ok(())
            } else {
                std::process::exit(1)
            }
        }
        cli::CliAction::Launch(launch) => {
            // A configured always-elevated profile applies only to a plain
            // launch. The ordinary UAC path below still validates the name
            // against detected shells before any prompt is shown.
            let automatic = elevate::automatic_elevation(
                &launch,
                config::load()
                    .ok()
                    .and_then(|cfg| cfg.elevated_profile)
                    .as_deref(),
            );
            let launch = match automatic {
                Some(profile) => cli::Launch {
                    elevated: true,
                    profile: Some(profile),
                    ..launch
                },
                None => launch,
            };
            let requested = launch.elevated;
            // The badge follows the token, including a window Explorer
            // started with "Run as administrator" and no `--elevated`.
            // A failed token query counts as elevated, so the restrictions
            // stay on. Only the flag relaunches, and only when the query
            // succeeds and says this process is not elevated.
            let elevated = requested || elevate::process_is_elevated();
            // `--elevated` relaunches through UAC unless this process is
            // already the elevated one. The child receives only the
            // allowlisted argv, then resolves `-p` from its own detection.
            let launch = if requested {
                let forwarded = elevate::forward_args(&launch)?;
                // A name that is not installed fails before the UAC prompt.
                // The command that goes with it is not kept: the elevated
                // process detects its shells again and matches the name.
                if let Some(name) = launch.profile.as_deref() {
                    let found = shells::detect();
                    shells::require_profile_by_name(&found, name)?;
                }
                if !elevate::process_is_elevated() {
                    let exe = std::env::current_exe()
                        .map_err(|error| format!("could not find bayan.exe: {error}"))?;
                    elevate::relaunch(&exe, &forwarded)?;
                    return Ok(());
                }
                match cli::parse(forwarded)? {
                    cli::CliAction::Launch(clean) => clean,
                    _ => {
                        return Err("elevation relaunch was not a launch".into());
                    }
                }
            } else {
                launch
            };
            // Gate the folder before shell detection: a refused path should
            // not wait on `wsl.exe`. An elevated launch has no folder.
            let directory = match launch.directory {
                Some(raw) if !elevated => Some(cli::gate_start_dir(&raw)?),
                Some(_) | None => None,
            };
            let (profile_command, profile_name, shells) = if elevated {
                let found = shells::detect();
                let command = match launch.profile.as_deref() {
                    Some(name) => shells::require_profile_by_name(&found, name)?
                        .command
                        .clone(),
                    None => shells::elevated_default_command(&found),
                };
                (Some(command), None, Some(found))
            } else {
                // Detection moves into `run`: a custom profile can only be
                // resolved once config.json has been read, and detecting here
                // too would run the WSL probe twice.
                (None, launch.profile, None)
            };
            // Opening Bayan returns to the programs a closed window left
            // running. Any argument asks for something of its own, so only a
            // bare launch does this, and never an administrator's.
            #[cfg(windows)]
            if !elevated && std::env::args_os().len() == 1 && keep::show_kept() {
                return Ok(());
            }
            run(Startup {
                directory,
                profile_name,
                profile_command,
                command: launch.command.filter(|argv| may_start(elevated, argv)),
                shells,
                elevated,
                maximized: launch.maximized,
                new_window: launch.new_window,
            })
        }
    }
}

/// An administrator window starts no command from its arguments. Telnet is no
/// program: it is a connection this window opens itself.
fn may_start(elevated: bool, argv: &[String]) -> bool {
    !elevated || telnet::pane_target(&argv.join(" ")).is_some()
}

/// The directory half of [`cli::parse`], gated the way `#45` gated it.
/// The test below calls this so those cases stay on the same function.
#[cfg(test)]
fn cli_start_dir(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> Result<Option<String>, String> {
    cli::start_directory(args)
}

/// The subclass and the call-wnd hook both go through this. A message
/// that is not a settings change leaves the dirty bit alone.
#[cfg(windows)]
fn note_a11y_message(message: u32) {
    if a11y::message_triggers_reread(message) {
        A11Y_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// `SetWindowSubclass` procedure. `DefSubclassProc` keeps the message
/// moving; a null hwnd is the unit test, which has no window to forward to.
#[cfg(windows)]
unsafe extern "system" fn a11y_subclass_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_NCDESTROY;
    note_a11y_message(msg);
    keep::note_message(hwnd, msg, wparam);
    if msg == WM_NCDESTROY && !hwnd.is_null() {
        if let Some(api) = comctl_fns() {
            // SAFETY: this hwnd was subclassed with this procedure and id.
            // Removing it on WM_NCDESTROY is the documented order, before
            // the default subclass procedure runs.
            unsafe { (api.remove)(hwnd, Some(a11y_subclass_proc), A11Y_SUBCLASS_ID) };
        }
        unhook_a11y();
    }
    if hwnd.is_null() {
        return 0;
    }
    if let Some(api) = comctl_fns() {
        // winit reports a button without its place, and Bayan takes the last
        // motion's. When Windows delivers a press before the motion that led
        // to it, the press would land where the pointer was. So the place goes
        // first, as a motion; winit drops one that changes nothing.
        // Not for the release winit posts when a move or a resize ends: it has
        // no place in it, only zeros.
        if mouse::is_button_message(msg) && lparam != 0 {
            use windows_sys::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE;
            // SAFETY: as below. A button and a motion carry the same two
            // words: the keys held and the client position.
            unsafe { (api.def)(hwnd, WM_MOUSEMOVE, wparam & 0xffff, lparam) };
        }
        // SAFETY: DefSubclassProc was loaded from the same System32
        // comctl32 that installed this subclass. The pointers belong to
        // this call.
        unsafe { (api.def)(hwnd, msg, wparam, lparam) }
    } else {
        0
    }
}

#[cfg(windows)]
unsafe extern "system" fn a11y_call_hook(
    code: i32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    if code >= 0 {
        // SAFETY: for WH_CALLWNDPROC, lParam is a pointer to a CWPSTRUCT
        // that lives for this call.
        let cwp = &*(lparam as *const windows_sys::Win32::UI::WindowsAndMessaging::CWPSTRUCT);
        note_a11y_message(cwp.message);
        keep::note_message(cwp.hwnd, cwp.message, cwp.wParam);
        let ours = A11Y_HWND.load(std::sync::atomic::Ordering::Relaxed);
        if cwp.message == windows_sys::Win32::UI::WindowsAndMessaging::WM_NCDESTROY
            && cwp.hwnd == ours
            && !ours.is_null()
        {
            unhook_a11y();
        }
    }
    // SAFETY: a null hook handle asks CallNextHookEx to walk the chain
    // without naming ours. Documented.
    windows_sys::Win32::UI::WindowsAndMessaging::CallNextHookEx(
        std::ptr::null_mut(),
        code,
        wparam,
        lparam,
    )
}

/// Prefer `SetWindowSubclass` (it sees messages sent to this hwnd). When
/// comctl32 v6 is not the active context the export is missing, and the
/// thread's `WH_CALLWNDPROC` hook is the path that still sees a sent
/// `WM_SETTINGCHANGE`.
#[cfg(windows)]
fn install_a11y_watch(hwnd: windows_sys::Win32::Foundation::HWND) {
    A11Y_HWND.store(hwnd, std::sync::atomic::Ordering::Relaxed);
    if try_set_window_subclass(hwnd) {
        return;
    }
    if !A11Y_HOOK
        .load(std::sync::atomic::Ordering::Relaxed)
        .is_null()
    {
        return;
    }
    // SAFETY: the hook procedure is 'static. A null module with the
    // current thread id installs a thread hook, which is what a sent
    // message to this window needs. GetCurrentThreadId takes no pointers.
    let installed = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowsHookExW(
            windows_sys::Win32::UI::WindowsAndMessaging::WH_CALLWNDPROC,
            Some(a11y_call_hook),
            std::ptr::null_mut(),
            windows_sys::Win32::System::Threading::GetCurrentThreadId(),
        )
    };
    if installed.is_null() {
        eprintln!("bayan: could not watch High Contrast changes");
    } else {
        A11Y_HOOK.store(installed, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(windows)]
fn unhook_a11y() {
    let hook = A11Y_HOOK.swap(std::ptr::null_mut(), std::sync::atomic::Ordering::Relaxed);
    if hook.is_null() {
        return;
    }
    // SAFETY: `hook` is the HHOOK returned by SetWindowsHookExW for this
    // thread, or it was already taken. UnhookWindowsHookEx releases it.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(hook);
    }
}

#[cfg(windows)]
type SetSubclassFn = unsafe extern "system" fn(
    windows_sys::Win32::Foundation::HWND,
    windows_sys::Win32::UI::Shell::SUBCLASSPROC,
    usize,
    usize,
) -> i32;
#[cfg(windows)]
type DefSubclassFn = unsafe extern "system" fn(
    windows_sys::Win32::Foundation::HWND,
    u32,
    windows_sys::Win32::Foundation::WPARAM,
    windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT;
#[cfg(windows)]
type RemoveSubclassFn = unsafe extern "system" fn(
    windows_sys::Win32::Foundation::HWND,
    windows_sys::Win32::UI::Shell::SUBCLASSPROC,
    usize,
) -> i32;

#[cfg(windows)]
struct ComctlFns {
    set: SetSubclassFn,
    def: DefSubclassFn,
    remove: RemoveSubclassFn,
}

#[cfg(windows)]
fn comctl_fns() -> Option<&'static ComctlFns> {
    use std::sync::OnceLock;
    static FNS: OnceLock<Option<ComctlFns>> = OnceLock::new();
    FNS.get_or_init(load_comctl).as_ref()
}

#[cfg(windows)]
fn load_comctl() -> Option<ComctlFns> {
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    let wide: Vec<u16> = "comctl32.dll"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: the path is a null-terminated UTF-16 string. SEARCH_SYSTEM32
    // refuses a comctl32 planted next to the executable. The module stays
    // loaded: the subclass pointers need it for the process lifetime.
    let lib = unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if lib.is_null() {
        return None;
    }
    let proc_of = |name: &[u8]| {
        // SAFETY: `name` is a null-terminated ANSI export. The pointer is
        // null or that export in the System32 module.
        unsafe { GetProcAddress(lib, name.as_ptr()) }
    };
    let set = proc_of(b"SetWindowSubclass\0")?;
    let def = proc_of(b"DefSubclassProc\0")?;
    let remove = proc_of(b"RemoveWindowSubclass\0")?;
    // SAFETY: each name is the export of that exact ABI. A function
    // pointer is the same size as every other function pointer.
    let (set, def, remove) = unsafe {
        (
            std::mem::transmute::<unsafe extern "system" fn() -> isize, SetSubclassFn>(set),
            std::mem::transmute::<unsafe extern "system" fn() -> isize, DefSubclassFn>(def),
            std::mem::transmute::<unsafe extern "system" fn() -> isize, RemoveSubclassFn>(remove),
        )
    };
    Some(ComctlFns { set, def, remove })
}

#[cfg(windows)]
fn try_set_window_subclass(hwnd: windows_sys::Win32::Foundation::HWND) -> bool {
    let Some(api) = comctl_fns() else {
        return false;
    };
    // SAFETY: hwnd is this window's live handle. The procedure and id are
    // the pair RemoveWindowSubclass uses on WM_NCDESTROY.
    unsafe { (api.set)(hwnd, Some(a11y_subclass_proc), A11Y_SUBCLASS_ID, 0) != 0 }
}

/// Open the GPU on its own thread. [`UserEvent::GpuWarm`] says it is done.
fn warm_gpu(proxy: EventLoopProxy<UserEvent>) -> std::sync::mpsc::Receiver<Option<gpu::Warm>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(gpu::warm());
        let _ = proxy.send_event(UserEvent::GpuWarm);
    });
    rx
}

fn run(startup: Startup) -> Result<(), String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Ok(path) = cli::exe_display(&exe) {
            let app_id = jumplist::app_user_model_id(&path);
            if let Err(error) = jumplist::set_process_app_id(&app_id) {
                eprintln!("bayan: AppUserModelID: {error}");
            }
        }
    }
    prof::init();
    prof::mark("main start");
    // before the event loop and the GPU: the scan is the longest wait
    // between the first frame and the cursor, and it needs neither
    fonts::prewarm(startup.elevated);
    let mut event_loop_builder = EventLoop::<UserEvent>::with_user_event();
    #[cfg(windows)]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        event_loop_builder.with_msg_hook(|msg| {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, WM_HOTKEY};
            // SAFETY: winit's msg hook is handed a pointer to the MSG being
            // dispatched, valid for the duration of the callback. It is only read.
            let m = unsafe { &*(msg as *const MSG) };
            // WM_SETTINGCHANGE, WM_SYSCOLORCHANGE and WM_THEMECHANGED are
            // sent, not posted, so this hook never observes them. The
            // window subclass does.
            if m.message == WM_HOTKEY && m.wParam == QUAKE_ID {
                QUAKE_HIT.store(true, std::sync::atomic::Ordering::Relaxed);
                return true; // consumed
            }
            // tray icon / toast callback: a click summons the window
            if m.message == toast::TRAY_MSG {
                let event = (m.lParam as u32) & 0xffff;
                if event == toast::NIN_BALLOONUSERCLICK || event == toast::WM_LBUTTONUP {
                    SUMMON_HIT.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                if event == toast::WM_CONTEXTMENU {
                    keep::TRAY_MENU_HIT.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                if event == toast::WM_MOUSEMOVE {
                    keep::TRAY_HOVER_HIT.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                return true; // ours either way
            }
            // a plain launch found this kept window
            if m.message != 0 && m.message == keep::show_message() {
                SUMMON_HIT.store(true, std::sync::atomic::Ordering::Relaxed);
                return true;
            }
            false
        });
    }
    let event_loop = event_loop_builder
        .build()
        .map_err(|error| format!("Could not create the event loop: {error}"))?;
    event_loop.set_control_flow(ControlFlow::Wait);
    prof::mark("event loop built");
    let proxy = event_loop.create_proxy();
    let (mut cfg, config_load_error) = match config::load() {
        Ok(cfg) => (cfg, None),
        Err(error) => (config::UserConfig::default(), Some(error.to_string())),
    };
    cfg.system_apps_light =
        theme::read_apps_use_light_theme().map(|v| theme::apps_use_light_theme(Some(v)));
    // config.lua merges over JSON only when its bytes are already approved
    // and the token is not elevated. An elevated token (UAC or Explorer's
    // Run as administrator) keeps the JSON and runs no script and no plugin.
    let lua = lua_host::load_with(&cfg, &config::bayan_dir(), startup.elevated);
    for err in &lua.errors {
        eprintln!("bayan: {err}");
    }
    if let Some(notice) = &lua.notice {
        eprintln!("bayan: {notice}");
    }
    let lua_pending = lua.pending;
    let lua_plugins = lua.plugins;
    let lua_errors = lua.shown;
    let lua_notice = lua.notice;
    let json_config = lua.persisted;
    cfg = lua.config;
    // debug hook: BAYAN_ARABIC_FONT=<family> draws terminal Arabic in that
    // font for this run only (config.json is not written unless a setting
    // is changed in the panel), so the setting is screenshot-verifiable
    if let Some(v) = dev_hook("BAYAN_ARABIC_FONT") {
        cfg.arabic_font = v.to_str().map(str::to_string);
    }
    // a window that starts on the GPU has the longest wait of the start ahead
    // of it, so that runs beside the rest from here
    let gpu_first = cfg!(not(windows))
        || cfg.opacity_level() < 1.0
        || cfg.renderer.as_deref() == Some("gpu")
        || dev_hook("BAYAN_SHADER").is_some();
    let warming = gpu_first.then(|| warm_gpu(proxy.clone()));
    // `-p` is resolved here, not in `dispatch`: only now are the custom
    // profiles known. A name that matches nothing is still a startup error,
    // exactly as it was when only detected shells existed.
    let shells_ready = startup.profile_name.is_some() || startup.shells.is_some();
    let (detected_shells, start_profile) = match startup.profile_name.as_deref() {
        Some(name) => {
            let detected = shells::detect();
            let merged = profiles::merge(&detected, &cfg.profiles);
            let profile = shells::require_profile(&merged, name)?.clone();
            (detected, Some(profile))
        }
        None => {
            let detected = startup.shells.unwrap_or_default();
            // Elevated: the command was resolved before the UAC prompt, from
            // detected shells only. A missing match is not a fallback to
            // config.shell; it is the command the caller already validated.
            let profile = startup.profile_command.as_ref().map(|command| {
                detected
                    .iter()
                    .find(|shell| shell.command == *command)
                    .cloned()
                    .unwrap_or_else(|| shells::Shell {
                        name: command.clone(),
                        command: command.clone(),
                        ..shells::Shell::default()
                    })
            });
            (detected, profile)
        }
    };
    if !shells_ready {
        let profiles_proxy = proxy.clone();
        std::thread::spawn(move || {
            let _ = profiles_proxy.send_event(UserEvent::ShellProfiles(shells::detect()));
        });
    }
    // Custom profiles are a standard-user feature. An elevated token keeps
    // the detected list alone, so config.json cannot name its program.
    let shell_profiles = if startup.elevated {
        detected_shells.clone()
    } else {
        profiles::merge(&detected_shells, &cfg.profiles)
    };
    // plugins load once, before the first renderer, so a plugin theme named in
    // the config resolves on the very first frame. An elevated token loads
    // none: ~/.bayan/plugins is writable before UAC, and a send would reach
    // the elevated shell after the confirm card.
    let plug = plugins::init(startup.elevated, &cfg.disabled_plugins());
    if !plug.failed.is_empty() {
        eprintln!(
            "bayan: {} plugin(s) failed — see {}",
            plug.failed.len(),
            config::bayan_dir().join("plugins.log").display()
        );
    }
    // Before the Explorer entry and the jump list, which both store a label.
    lang::set(cfg.lang());
    // Optional installer / settings hook: the key is absent unless someone
    // set it. Failure here must not stop the terminal from opening.
    if let Some(enabled) = cfg.explorer_context_menu {
        // Skip the write when the verbs already match this exe, or are already gone.
        if let Err(error) = context_menu::sync_enabled(enabled) {
            eprintln!("bayan: Explorer menu: {error}");
        }
    }
    if let Some(enabled) = cfg.terminal_handoff {
        if let Err(error) = handoff::set_enabled(enabled) {
            eprintln!("bayan: terminal handoff: {error}");
        }
    }
    if shells_ready {
        // A `-p` launch detected synchronously, so its jump list is written
        // here; the background inventory writes it when it reports. Custom
        // profiles are included as `-p <name>`, which this process resolves.
        if let Err(error) =
            jumplist::refresh(&shell_profiles, elevate::may_write_bayan(startup.elevated))
        {
            eprintln!("bayan: jump list: {error}");
        }
    }
    // debug hook: BAYAN_LANG=<id> starts in that language without touching
    // config.json, so the English layout can be screenshot-verified
    if let Some(v) = dev_hook("BAYAN_LANG") {
        lang::set(lang::Lang::from_config(v.to_str()));
    }
    let config_path = config::config_path();
    let baseline_bytes = std::fs::read(&config_path).ok();
    let reload_proxy = proxy.clone();
    let config_watch = config_watch::spawn(
        config_path,
        // the file's own content: config.lua's overrides are not in it
        json_config.clone(),
        baseline_bytes.as_deref(),
        move |msg| {
            let _ = reload_proxy.send_event(UserEvent::ConfigReloaded(msg));
        },
    );
    let mut app = App::new(proxy, cfg, config_load_error, startup.directory);
    app.warm_gpu = warming;
    app.config_watch = config_watch;
    app.detected_shells = detected_shells;
    app.shell_profiles = shell_profiles;
    app.shell_profiles_ready = shells_ready;
    app.start_profile = start_profile;
    app.start_maximized = startup.maximized;
    app.new_window = startup.new_window;
    app.start_command = startup.command;
    app.elevated = startup.elevated;
    if shows_welcome(
        // Bayan writes one of these the first time it closes
        config::config_path().exists() || state_path().is_none_or(|p| p.exists()),
        startup.elevated,
        app.start_command.is_some(),
        dev_hook("BAYAN_PROFILE").is_some(),
    ) {
        app.config_notice = Some(ConfigNotice {
            text: tr(
                "أهلًا بك في بيان. الزر الأيمن للقائمة · Ctrl+Shift+P لكل الأوامر · ⚙ للإعدادات",
                "Welcome to Bayan. Right-click for the menu · Ctrl+Shift+P for every command · ⚙ for settings",
            )
            .into(),
            until: Some(Instant::now() + std::time::Duration::from_secs(20)),
        });
    }
    if startup.elevated {
        // A standard user's directory history is not launch input for an
        // elevated terminal, and an elevated exit must not rewrite it.
        app.frecency = frecency::Frecency::default();
    }
    #[cfg(not(test))]
    {
        app.paste_history = load_paste_history(&app.config, app.elevated);
        // no path when elevated: nothing is read, and nothing is written
        let file = (!app.elevated).then(|| config::bayan_dir().join("history.txt"));
        app.history = suggest::History::new(file);
        app.layouts = layouts_path()
            .map(|p| layouts::load_startup(app.elevated, &p))
            .unwrap_or_default();
    }
    app.serve_ctl();
    // Persistent forwards start with the window. An elevated window never
    // auto-starts a network listener; a refused spec is skipped, not a
    // startup error card.
    #[cfg(windows)]
    if !app.elevated {
        let auto: Vec<forwards::Spec> = app
            .config
            .ssh_forwards
            .iter()
            .filter(|s| s.auto_start && forwards::validate(s).is_ok())
            .cloned()
            .collect();
        for spec in auto {
            app.start_forward(&spec);
        }
    }
    // App::new starts neutral so a test never reads the machine's High
    // Contrast theme; the running window reads it here.
    app.a11y = a11y::read_snapshot();
    app.inflight_a11y = app.a11y;
    app.json_config = json_config;
    app.lua_plugins = lua_plugins;
    app.lua_pending = lua_pending;
    app.lua_errors = lua_errors;
    app.lua_notice = lua_notice;
    let result = event_loop.run_app(&mut app);
    if let Some(error) = app.startup_error {
        return Err(error);
    }
    result.map_err(|error| format!("The event loop failed: {error}"))
}

/// The one winit event loop this process may own, as a proxy.
///
/// winit 0.30 allows a single `EventLoop` per process. A second `build`
/// fails with `EventLoopError::RecreationAttempt`, and dropping the loop does not clear
/// that flag. Every test that needs a proxy must call this and must not
/// build its own loop — a second builder in another test module panics
/// whichever of the two runs second. The loop is leaked so the proxy's
/// window target stays alive for the rest of the process.
#[cfg(all(test, windows))]
pub(crate) fn test_proxy() -> EventLoopProxy<UserEvent> {
    use std::sync::OnceLock;
    use winit::platform::windows::EventLoopBuilderExtWindows;
    static PROXY: OnceLock<EventLoopProxy<UserEvent>> = OnceLock::new();
    PROXY
        .get_or_init(|| {
            let el = EventLoop::<UserEvent>::with_user_event()
                .with_any_thread(true)
                .build()
                .expect("event loop");
            let proxy = el.create_proxy();
            std::mem::forget(el);
            proxy
        })
        .clone()
}

#[cfg(all(test, not(windows)))]
pub(crate) fn test_proxy() -> EventLoopProxy<UserEvent> {
    unimplemented!("the test event loop is built with the Windows message hook")
}

/// OSC 52 writes only from the focused pane of the active tab.
/// `tabs` is `(focused index, pane ids)` per tab. A background tab's pane
/// is not the focused slot of `active`, so it does not match.
fn osc52_pane_is_focused(tabs: &[(usize, &[u64])], active: usize, source: u64) -> bool {
    let Some((focused, panes)) = tabs.get(active) else {
        return false;
    };
    panes.get(*focused) == Some(&source)
}

/// How the language list names a choice; `None` follows Windows, and says
/// which language that is.
fn language_choice_name(choice: Option<lang::Lang>) -> String {
    match choice {
        Some(l) => l.native_name().to_string(),
        None => format!(
            "{} ({})",
            tr("النظام", "System"),
            lang::system().native_name()
        ),
    }
}

/// The language list filtered by `query`, which may be written in the
/// language itself, in English, or as an id: a reader who cannot read the
/// interface on screen still finds theirs.
fn language_choices(query: &str) -> Vec<(Option<lang::Lang>, String)> {
    let q = query.trim().to_lowercase();
    std::iter::once(None)
        .chain(lang::Lang::ALL.into_iter().map(Some))
        .map(|choice| (choice, language_choice_name(choice)))
        .filter(|(choice, name)| {
            name.to_lowercase().contains(&q)
                || choice.is_some_and(|l| {
                    l.id().eq_ignore_ascii_case(&q) || l.english_name().to_lowercase().contains(&q)
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn identical_vertices_still_redraw_after_an_atlas_upload() {
        assert!(super::frame_unchanged(true, b"quads", b"quads", false));
        assert!(!super::frame_unchanged(true, b"quads", b"quads", true));
        assert!(!super::frame_unchanged(false, b"quads", b"quads", false));
        assert!(!super::frame_unchanged(true, b"old", b"new", false));
    }

    #[test]
    fn only_a_new_state_that_concerns_the_user_is_news() {
        use super::{status_news, StatusNews};
        use crate::status::State::*;
        for (before, after, news) in [
            (None, Some(Blocked), StatusNews::Waiting),
            (Some(Working), Some(Blocked), StatusNews::Waiting),
            (Some(Blocked), Some(Blocked), StatusNews::Nothing),
            (Some(Working), Some(Done), StatusNews::Result),
            (Some(Working), Some(Error), StatusNews::Result),
            (Some(Blocked), Some(Working), StatusNews::Nothing),
            (Some(Done), None, StatusNews::Nothing),
            (Some(Done), Some(Idle), StatusNews::Nothing),
        ] {
            assert_eq!(status_news(before, after), news, "{before:?} -> {after:?}");
        }
    }

    #[test]
    fn shell_program_name_takes_the_first_token_basename_stem() {
        assert_eq!(
            super::shell_program_name("powershell.exe -NoLogo"),
            "powershell"
        );
        assert_eq!(
            super::shell_program_name("C:\\Windows\\System32\\cmd.exe"),
            "cmd"
        );
        assert_eq!(super::shell_program_name("/bin/bash"), "bash");
        assert_eq!(super::shell_program_name("pwsh"), "pwsh");
        assert_eq!(super::shell_program_name("POWERSHELL.EXE"), "POWERSHELL");
        // four bytes from the end is inside a letter here
        assert_eq!(
            super::shell_program_name(r"C:\Users\田中 太郎\x.exe"),
            "田中"
        );
        assert_eq!(super::shell_program_name("بيان"), "بيان");
        assert_eq!(super::shell_program_name(""), "");
    }

    #[test]
    fn occluded_minimized_or_hidden_is_not_paintable() {
        assert!(super::window_paints(false, false, false));
        assert!(!super::window_paints(true, false, false), "occluded");
        assert!(!super::window_paints(false, true, false), "minimized");
        assert!(!super::window_paints(false, false, true), "hidden");
        assert!(!super::window_paints(true, true, true));
    }

    #[test]
    fn minimized_is_a_zero_size_or_the_iconic_bit() {
        assert!(super::minimized_now(true, Some(false)), "0×0 is minimized");
        assert!(super::minimized_now(true, None));
        assert!(
            super::minimized_now(false, Some(true)),
            "iconic wins over a stale size"
        );
        assert!(!super::minimized_now(false, Some(false)));
        assert!(
            !super::minimized_now(false, None),
            "a failed query is not minimized"
        );
        assert!(super::minimized_cleared(false, Some(false)));
        assert!(!super::minimized_cleared(true, Some(false)), "still 0×0");
        assert!(!super::minimized_cleared(false, Some(true)));
        assert!(
            !super::minimized_cleared(false, None),
            "unknown iconic state keeps the latch"
        );
    }

    #[test]
    fn restore_paints_once_when_the_window_becomes_visible() {
        assert!(super::became_shown(false, true));
        assert!(
            !super::became_shown(true, true),
            "a resize is not a restore"
        );
        assert!(!super::became_shown(true, false));
        assert!(!super::became_shown(false, false));
    }

    /// Bell, cwd, title, and the active tab's PTY all ask for a frame.
    /// While the window is hidden that ask is deferred. A background tab's
    /// grid never paints on its own chunk.
    #[test]
    fn paint_gate_defers_when_hidden_and_skips_a_background_grid() {
        use super::PaintGate;
        assert_eq!(super::gate_paint(false, true), PaintGate::Defer);
        assert_eq!(super::gate_paint(false, false), PaintGate::Defer);
        assert_eq!(super::gate_paint(true, true), PaintGate::Redraw);
        assert_eq!(super::gate_paint(true, false), PaintGate::Skip);

        // A burst of PTY, bell, and title events while minimized must not
        // enter redraw. Restore is `became_shown`, not a stored dirty bit.
        let mut redraws = 0u32;
        let mut dirty = false;
        for on_screen in [true, false, true] {
            match super::gate_paint(false, on_screen) {
                PaintGate::Redraw => redraws += 1,
                PaintGate::Defer => dirty = true,
                PaintGate::Skip => {}
            }
        }
        assert_eq!(redraws, 0);
        assert!(dirty);
    }

    #[test]
    fn minimized_busy_tab_arms_no_timer_and_does_not_pulse() {
        let now = Instant::now();
        let plan = super::plan_idle(
            now,
            super::BUSY_PULSE,
            super::WakeInputs {
                shown: false,
                dot: Some(now),
                blink: Some(now + Duration::from_millis(530)),
                scroll: Some(now + Duration::from_millis(8)),
                scrollbar: Some(now + Duration::from_millis(100)),
                notice: Some(now + Duration::from_secs(8)),
                countdown: None,
                trail: None,
                reader: None,
                tooltip: None,
                output: None,
                side: None,
            },
        );
        assert!(!plan.pulse_redraw);
        assert_eq!(plan.wake, None, "ControlFlow::Wait, no visual timer");
    }

    #[test]
    fn visible_busy_background_tab_keeps_the_dot_pulse() {
        let now = Instant::now();
        let soon = now + Duration::from_millis(50);
        let plan = super::plan_idle(
            now,
            super::BUSY_PULSE,
            super::WakeInputs {
                shown: true,
                dot: Some(now),
                blink: Some(soon),
                scroll: None,
                scrollbar: None,
                notice: None,
                countdown: None,
                trail: None,
                reader: None,
                tooltip: None,
                output: None,
                side: None,
            },
        );
        assert!(plan.pulse_redraw);
        assert_eq!(plan.wake, Some(soon), "the earlier blink wins over 600ms");
    }

    #[test]
    fn a_busy_tab_draws_its_dot_on_a_timer_not_frame_after_frame() {
        let now = Instant::now();
        let drew = now - Duration::from_millis(1);
        let plan = |now, dot, countdown| {
            super::plan_idle(
                now,
                super::BUSY_PULSE,
                super::WakeInputs {
                    shown: true,
                    dot,
                    blink: None,
                    scroll: None,
                    scrollbar: None,
                    notice: None,
                    countdown,
                    trail: None,
                    reader: None,
                    tooltip: None,
                    output: None,
                    side: None,
                },
            )
        };
        let at = drew + super::BUSY_PULSE;
        for (dot, countdown) in [(Some(at), None), (None, Some(at))] {
            let just_drawn = plan(now, dot, countdown);
            assert!(
                !just_drawn.pulse_redraw,
                "a frame must not ask for the next"
            );
            assert_eq!(just_drawn.wake, Some(at));
            let later = plan(at, dot, countdown);
            assert!(later.pulse_redraw);
            assert_eq!(
                later.wake,
                Some(at + super::BUSY_PULSE),
                "never in the past"
            );
        }
    }

    #[test]
    fn output_held_back_wakes_only_a_visible_window() {
        let now = Instant::now();
        let at = now + Duration::from_millis(80);
        let plan = |shown| {
            super::plan_idle(
                now,
                super::BUSY_PULSE,
                super::WakeInputs {
                    shown,
                    dot: None,
                    blink: None,
                    scroll: None,
                    scrollbar: None,
                    notice: None,
                    countdown: None,
                    trail: None,
                    reader: None,
                    tooltip: None,
                    output: Some(at),
                    side: None,
                },
            )
        };
        assert_eq!(plan(true).wake, Some(at));
        assert_eq!(plan(false).wake, None, "restoring the window paints it");
    }

    #[test]
    fn a_reader_deadline_still_wakes_a_hidden_window() {
        let now = Instant::now();
        let at = now + Duration::from_millis(100);
        let plan = super::plan_idle(
            now,
            super::BUSY_PULSE,
            super::WakeInputs {
                shown: false,
                dot: Some(now),
                blink: Some(now + Duration::from_millis(10)),
                scroll: None,
                scrollbar: None,
                notice: None,
                countdown: None,
                trail: None,
                reader: Some(at),
                tooltip: None,
                output: None,
                side: None,
            },
        );
        assert!(!plan.pulse_redraw);
        assert_eq!(plan.wake, Some(at));
    }

    #[test]
    fn an_idle_visible_window_waits_without_a_timer() {
        let plan = super::plan_idle(
            Instant::now(),
            super::BUSY_PULSE,
            super::WakeInputs {
                shown: true,
                dot: None,
                blink: None,
                scroll: None,
                scrollbar: None,
                notice: None,
                countdown: None,
                trail: None,
                reader: None,
                tooltip: None,
                output: None,
                side: None,
            },
        );
        assert!(!plan.pulse_redraw);
        assert_eq!(plan.wake, None);
    }

    #[test]
    fn command_timeout_counts_down_and_expires_without_killing() {
        let started = Instant::now();
        assert_eq!(command_timeout_remaining(started, started, 10), 10);
        assert_eq!(
            command_timeout_remaining(started, started + Duration::from_secs(4), 10),
            6
        );
        assert_eq!(
            command_timeout_remaining(started, started + Duration::from_secs(10), 10),
            0
        );
        assert_eq!(
            command_timeout_remaining(started, started + Duration::from_secs(99), 10),
            0
        );
        // A clock read from before the start cannot underflow the countdown.
        assert_eq!(
            command_timeout_remaining(started + Duration::from_secs(1), started, 10),
            10
        );
    }

    #[test]
    fn a_timeout_countdown_ticks_once_a_second_only_while_visible() {
        let now = Instant::now();
        let tick = now + Duration::from_secs(1);
        let plan = super::plan_idle(
            now,
            super::BUSY_PULSE,
            super::WakeInputs {
                shown: true,
                dot: None,
                blink: None,
                scroll: None,
                scrollbar: None,
                notice: None,
                countdown: Some(tick),
                trail: None,
                reader: None,
                tooltip: None,
                output: None,
                side: None,
            },
        );
        assert!(!plan.pulse_redraw, "drawn when the second is over");
        assert_eq!(plan.wake, Some(tick));

        let hidden = super::plan_idle(
            now,
            super::BUSY_PULSE,
            super::WakeInputs {
                shown: false,
                dot: None,
                blink: None,
                scroll: None,
                scrollbar: None,
                notice: None,
                countdown: Some(tick),
                trail: None,
                reader: None,
                tooltip: None,
                output: None,
                side: None,
            },
        );
        assert!(!hidden.pulse_redraw);
        assert_eq!(hidden.wake, None);
    }

    use super::*;
    use std::time::Duration;

    #[cfg(windows)]
    #[test]
    fn subclass_proc_sets_the_dirty_flag_for_each_live_message() {
        for msg in [
            a11y::WM_SETTINGCHANGE,
            a11y::WM_SYSCOLORCHANGE,
            a11y::WM_THEMECHANGED,
        ] {
            A11Y_DIRTY.store(false, std::sync::atomic::Ordering::Relaxed);
            // SAFETY: a null hwnd is the test's stand-in. The procedure
            // records the message and returns without calling DefSubclassProc.
            unsafe {
                a11y_subclass_proc(std::ptr::null_mut(), msg, 0, 0, 0, 0);
            }
            assert!(
                A11Y_DIRTY.swap(false, std::sync::atomic::Ordering::Relaxed),
                "{msg:#x} did not ask for a re-read"
            );
        }
        A11Y_DIRTY.store(false, std::sync::atomic::Ordering::Relaxed);
        // SAFETY: a null hwnd returns before DefSubclassProc. WM_PAINT is
        // not a settings message, so the dirty bit stays clear.
        unsafe {
            a11y_subclass_proc(std::ptr::null_mut(), 0x000F, 0, 0, 0, 0);
        }
        assert!(!A11Y_DIRTY.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn the_window_installs_the_accessibility_watch() {
        let src = include_str!("main.rs");
        let head = src.split_once("mod tests").expect("test module").0;
        let needle = concat!("install_a11y", "_watch(h);");
        assert!(
            head.contains(needle),
            "the window never installs the accessibility watch"
        );
    }

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bayan-save-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn panel_cursor_survives_an_external_padding_edit() {
        // The last loaded file has the default cursor. The open panel set
        // the cursor to bar and has not saved. An external edit changes
        // only padding. The cursor stays bar; padding comes from the file.
        let base = config::UserConfig::default();
        let disk = config::encode(&base).unwrap();
        let from_editor = config::UserConfig {
            padding: Some(16),
            ..config::UserConfig::default()
        };
        let msg = config_watch::reload_from_bytes(
            base.clone(),
            &disk,
            &config::encode(&from_editor).unwrap(),
        )
        .expect("padding edit reloads");
        let config_watch::ReloadMsg::Applied {
            base: loaded_base, ..
        } = &msg
        else {
            panic!("padding edit parsed");
        };
        assert_eq!(
            loaded_base.padding, None,
            "the merge base is the previous file"
        );
        let live = config::UserConfig {
            cursor_style: Some("bar".into()),
            copy_on_select: Some(false),
            ..config::UserConfig::default()
        };
        let decision = decide_reload(&live, true, msg);
        assert_eq!(decision.config.cursor(), config::CursorStyle::Bar);
        assert!(!decision.config.copy_on_select_on());
        assert_eq!(decision.config.padding_px(), 16);
        assert!(decision.plan.padding);
        assert!(!decision.plan.cursor);
        assert!(
            decision.replaced.is_none(),
            "the file did not touch the cursor, so it does not announce an override"
        );
        // The next reload's base is the file we just loaded, not the merge.
        // A later file that still leaves the cursor unset keeps bar.
        let again = config::UserConfig {
            padding: Some(8),
            ..from_editor.clone()
        };
        let second = config_watch::ReloadMsg::Applied {
            config: Box::new(again),
            base: Box::new(from_editor),
            plan: config_watch::ApplyPlan::default(),
            deferred: Vec::new(),
        };
        let decision = decide_reload(&decision.config, true, second);
        assert_eq!(decision.config.cursor(), config::CursorStyle::Bar);
        assert_eq!(decision.config.padding_px(), 8);
    }

    /// The panel and the file both changed the font. The file wins that
    /// field. The panel's other unsaved edits stay.
    #[test]
    fn file_wins_when_the_panel_and_the_file_change_the_same_field() {
        let base = config::UserConfig {
            font_size: Some(14.0),
            ..config::UserConfig::default()
        };
        let live = config::UserConfig {
            font_size: Some(20.0),
            cursor_style: Some("bar".into()),
            ..base.clone()
        };
        let file = config::UserConfig {
            font_size: Some(18.0),
            ..base.clone()
        };
        let msg = config_watch::ReloadMsg::Applied {
            config: Box::new(file),
            base: Box::new(base),
            plan: config_watch::ApplyPlan::default(),
            deferred: Vec::new(),
        };
        let decision = decide_reload(&live, true, msg);
        assert_eq!(
            decision.config.font_size,
            Some(18.0),
            "the file's font wins the field both sides changed"
        );
        assert_eq!(decision.config.cursor(), config::CursorStyle::Bar);
        assert!(decision.plan.font, "20 on screen versus 18 from the file");
        assert!(decision.replaced.is_some());
    }

    /// `apply_config_reload` takes its plan from [`decide_reload`], which
    /// diffs the live config against the merge. Comparing the raw file to
    /// itself would drop the padding rebuild; comparing the live config to
    /// the raw file would rebuild a font the merge kept.
    #[test]
    fn reload_plan_compares_the_live_config_with_the_merge() {
        let base = config::UserConfig {
            font_size: Some(14.0),
            ..config::UserConfig::default()
        };
        let disk = config::encode(&base).unwrap();
        let from_editor = config::UserConfig {
            font_size: Some(14.0),
            padding: Some(12),
            ..config::UserConfig::default()
        };
        let msg =
            config_watch::reload_from_bytes(base, &disk, &config::encode(&from_editor).unwrap())
                .expect("padding edit reloads");
        let config_watch::ReloadMsg::Applied {
            plan: disk_plan,
            config: file,
            ..
        } = &msg
        else {
            panic!("the external edit parsed");
        };
        assert!(!disk_plan.font);
        assert!(disk_plan.padding);
        let live = config::UserConfig {
            font_size: Some(20.0),
            ..config::UserConfig::default()
        };
        // The comparison this test guards. Dropping `live` (diffing the
        // file with itself) makes padding false. Diffing `live` with the
        // raw file makes font true.
        let against_raw = plan_against_live(&live, file);
        assert!(against_raw.0.font);
        let decision = decide_reload(&live, false, msg);
        assert_eq!(decision.config.font_size, Some(20.0));
        assert_eq!(decision.config.padding_px(), 12);
        assert!(
            !decision.plan.font,
            "the merge kept 20, which is already on screen"
        );
        assert!(decision.plan.padding);
        assert!(decision.replaced.is_none());
    }

    #[test]
    fn truncated_config_reload_blocks_saving() {
        let current = config::UserConfig {
            font_size: Some(22.0),
            cursor_style: Some("bar".into()),
            osc52: Some("copy".into()),
            ..config::UserConfig::default()
        };
        let bytes = config::encode(&current).unwrap();
        let msg = config_watch::reload_from_bytes(
            current.clone(),
            &bytes,
            br#"{"font_size":99.0,"cursor_style":"underline""#,
        )
        .expect("a truncated file is a reload message");
        let decision = decide_reload(&current, false, msg);
        assert!(
            decision.load_error.is_some(),
            "truncated json is a load error"
        );
        assert_eq!(decision.config.font_size, Some(22.0));
        assert_eq!(decision.config.cursor(), config::CursorStyle::Bar);
        assert!(decision.config.osc52_copy_enabled());
        assert!(save_bytes(&decision.load_error, &decision.config).is_err());
        let dir = temp_dir("truncated");
        let path = dir.join("config.json");
        assert!(!path.exists(), "a blocked save must not create config.json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_json_reload_blocks_saving() {
        let current = config::UserConfig {
            font_size: Some(22.0),
            arabic_font: Some("Amiri".into()),
            ..config::UserConfig::default()
        };
        let bytes = config::encode(&current).unwrap();
        let msg = config_watch::reload_from_bytes(current.clone(), &bytes, b"{oops")
            .expect("invalid json is a reload message");
        let decision = decide_reload(&current, false, msg);
        assert!(decision.load_error.is_some());
        assert_eq!(decision.config.arabic_font.as_deref(), Some("Amiri"));
        assert_eq!(decision.config.font_size, Some(22.0));
        assert!(save_bytes(&decision.load_error, &decision.config).is_err());
    }

    #[test]
    fn triggers_work_from_the_first_start() {
        let cfg = serde_json::from_str(r#"{"triggers":[{"pattern":"FAIL"}]}"#).unwrap();
        let app = App::new(test_proxy(), cfg, None, None);
        assert!(!app.triggers.is_empty());
    }

    #[test]
    fn deleting_config_json_clears_the_load_error_and_save_recreates_the_file() {
        let current = config::UserConfig {
            font_size: Some(22.0),
            cursor_style: Some("bar".into()),
            ..config::UserConfig::default()
        };
        // An earlier bad file is blocking saves. Deleting the file is not
        // another bad file: the running config stays, and a save writes it
        // back, never defaults over the user's settings.
        let [bad, deleted] = config_watch::reload_bad_then_missing(current.clone(), b"{oops");
        let mut blocked = decide_reload(&current, false, bad.unwrap());
        assert!(blocked.load_error.is_some());
        blocked = decide_reload(&blocked.config, false, deleted.expect("delete is noticed"));
        assert!(
            blocked.load_error.is_none(),
            "a missing file must not block save_config"
        );
        assert_eq!(blocked.config, current);
        let bytes = save_bytes(&blocked.load_error, &blocked.config).unwrap();
        let dir = temp_dir("deleted");
        let path = dir.join("config.json");
        config::write_bytes_at(&path, &bytes).unwrap();
        let restored = config::parse_bytes(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(restored, current);
        assert!(path.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Enough of an `App` to run `on_system_theme`. No window, so the caption
    /// flag is computed and then has nowhere to go; the renderer and the
    /// config sample are what the test can see.
    fn app_for_theme(cfg: config::UserConfig) -> App {
        let renderer = render::Renderer::new(1.0, &cfg, 0.0);
        let mut app = App::new(test_proxy(), cfg, None, None);
        app.startup_pending = false;
        app.renderer = Some(renderer);
        app.size = TermSize { cols: 80, rows: 24 };
        app
    }

    /// The window loop's theme handler. Removing `on_system_theme` fails
    /// this test: the renderer must take the new palette, and the config
    /// must record the sample. A named scheme stays put.
    #[test]
    fn on_system_theme_paints_the_renderer_and_records_the_sample() {
        let cfg = config::UserConfig {
            system_apps_light: Some(false),
            ..Default::default()
        };
        let mut app = app_for_theme(cfg);
        assert_eq!(app.renderer.as_ref().map(|r| r.bg), Some(theme::DARK.bg));
        app.on_system_theme(theme::SystemThemeEvent::Winit { light: true });
        assert_eq!(app.config.system_apps_light, Some(true));
        assert_eq!(
            app.renderer.as_ref().map(|r| r.bg),
            Some(theme::LIGHT.bg),
            "a light ThemeChanged must reach the renderer"
        );
        app.on_system_theme(theme::SystemThemeEvent::Winit { light: false });
        assert_eq!(app.config.system_apps_light, Some(false));
        assert_eq!(app.renderer.as_ref().map(|r| r.bg), Some(theme::DARK.bg));

        let locked = config::UserConfig {
            theme: Some("Dracula".into()),
            system_apps_light: Some(false),
            ..Default::default()
        };
        let dracula = render::theme_by_name("Dracula").unwrap().bg;
        let mut app = app_for_theme(locked);
        app.on_system_theme(theme::SystemThemeEvent::Winit { light: true });
        assert_eq!(app.config.system_apps_light, Some(true));
        assert_eq!(
            app.renderer.as_ref().map(|r| r.bg),
            Some(dracula),
            "a named scheme is not replaced"
        );
    }

    /// winit 0.30 emits `ThemeChanged` from `WM_SETTINGCHANGE` only while
    /// the window's preferred theme is unset. The registry sample wins;
    /// winit's own light/dark is the fallback. `on_theme_changed` is the
    /// function the event arm calls.
    #[test]
    fn theme_changed_follows_the_registry_while_preferred_theme_is_unset() {
        assert!(theme_event_from(false, Some(1)).is_light());
        assert!(!theme_event_from(true, Some(0)).is_light());
        assert!(theme_event_from(true, None).is_light());
        assert!(!theme_event_from(false, None).is_light());
        assert!(!theme_event_from(true, Some(2)).is_light());

        let cfg = config::UserConfig {
            system_apps_light: Some(false),
            ..Default::default()
        };
        let mut app = app_for_theme(cfg);
        app.on_theme_changed(false, Some(1));
        assert_eq!(app.config.system_apps_light, Some(true));
        assert_eq!(app.renderer.as_ref().map(|r| r.bg), Some(theme::LIGHT.bg));
        app.on_theme_changed(true, None);
        assert_eq!(app.renderer.as_ref().map(|r| r.bg), Some(theme::LIGHT.bg));
        app.on_theme_changed(false, None);
        assert_eq!(app.renderer.as_ref().map(|r| r.bg), Some(theme::DARK.bg));
    }

    #[test]
    fn the_cwd_argument_opens_a_local_folder_and_refuses_the_rest() {
        let os = |v: &[&str]| v.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        assert_eq!(cli_start_dir(os(&[])), Ok(None));
        let tmp = std::env::temp_dir();
        let tmp = tmp.to_str().expect("temp dir is Unicode");
        let want = term::accept_local_cwd(tmp);
        assert!(want.is_some());
        for args in [vec!["-d", tmp], vec!["--cwd", tmp]] {
            assert_eq!(cli_start_dir(os(&args)), Ok(want.clone()), "{args:?}");
        }
        let joined = format!("--cwd={tmp}");
        assert_eq!(cli_start_dir(os(&[&joined])), Ok(want.clone()));
        let here = std::env::current_dir().unwrap();
        assert_eq!(
            cli_start_dir(os(&["-d", "."])),
            Ok(term::accept_local_cwd(here.to_str().unwrap())),
            "a relative folder is taken from the current one"
        );
        // UNC and device forms are refused before anything is opened
        for bad in [
            r"\\server\share",
            "//server/share",
            r"\\?\C:\Windows",
            r"C:\no\such\bayan-cwd-arg",
        ] {
            assert!(cli_start_dir(os(&["-d", bad])).is_err(), "{bad}");
        }
        assert!(cli_start_dir(os(&["-d"])).is_err(), "a flag with no folder");
        assert!(cli_start_dir(os(&["--bogus"])).is_err(), "an unknown flag");
    }

    #[test]
    fn confirm_cards_send_only_into_the_pane_they_were_raised_for() {
        // R-02
        assert!(card_still_targets(Some(7), Some(7)));
        assert!(!card_still_targets(Some(7), Some(8)), "tab switched");
        assert!(!card_still_targets(Some(7), None), "pane gone");
        assert!(!card_still_targets(None, None));
        // R-01: the card says when a paste fans out
        assert_eq!(broadcast_note(0), None);
        assert_eq!(broadcast_note(1).as_deref(), Some(" — يُرسل إلى لوحتين"));
        assert_eq!(broadcast_note(2).as_deref(), Some(" — يُرسل إلى 3 لوحات"));
        assert_eq!(broadcast_note(10).as_deref(), Some(" — يُرسل إلى 11 لوحة"));
    }

    #[test]
    fn a_shortcut_edit_does_not_copy_lua_bindings_into_json() {
        use std::collections::HashMap;
        let mut saved = Some(HashMap::from([(
            "copy".to_string(),
            "ctrl+shift+c".to_string(),
        )]));
        let mut runtime = Some(HashMap::from([
            ("copy".to_string(), "ctrl+shift+c".to_string()),
            ("new-tab".to_string(), "ctrl+alt+t".to_string()),
        ]));
        apply_shortcut(
            &mut saved,
            &mut runtime,
            "copy",
            Some("ctrl+shift+x".into()),
        );
        assert_eq!(
            saved.as_ref().unwrap().get("copy").map(String::as_str),
            Some("ctrl+shift+x")
        );
        assert!(
            saved.as_ref().unwrap().get("new-tab").is_none(),
            "a lua binding must not be written into config.json: {saved:?}"
        );
        assert_eq!(
            runtime.as_ref().unwrap().get("new-tab").map(String::as_str),
            Some("ctrl+alt+t")
        );
        apply_shortcut(&mut saved, &mut runtime, "copy", None);
        assert!(
            !saved.as_ref().is_some_and(|m| m.contains_key("new-tab")),
            "clearing a shortcut must not copy the lua map: {saved:?}"
        );
        assert!(runtime.as_ref().unwrap().contains_key("new-tab"));
    }

    #[test]
    fn a_long_approval_card_scrolls_and_enter_waits() {
        let rows: Vec<String> = (0..40).map(|i| format!("row {i}")).collect();
        let (window, scroll, at_end) = lua_card_window(&rows, 0);
        assert_eq!(window.len(), LUA_CARD_ROWS);
        assert_eq!(scroll, 0);
        assert!(!at_end);
        assert_eq!(window[0], "row 0");
        let (end, _, at_end) = lua_card_window(&rows, 1000);
        assert!(at_end);
        assert_eq!(end.last().map(String::as_str), Some("row 39"));
        let short = vec!["only".to_string()];
        assert!(lua_card_window(&short, 0).2);

        let now = std::time::Instant::now();
        assert!(approval_ready(None, now));
        assert!(!approval_ready(Some(now + LUA_APPROVE_DELAY), now));
        assert!(approval_ready(
            Some(now - std::time::Duration::from_millis(1)),
            now
        ));
    }

    #[test]
    fn a_confirm_card_goes_away_with_its_pane() {
        // The card is keyed by pane id (R-02 keeps the send safe). When that
        // pane is removed — shell exit, pane close, or the whole tab — the
        // card itself has to go, or it stays painted over another tab and
        // Enter does nothing.
        let card = |pane| {
            Some(PendingPaste {
                kind: PendingKind::Command,
                pane,
                text: "echo hi\r".into(),
                lines: 1,
                chars: 8,
                reason: "test".into(),
                lua: None,
                scroll: 0,
                saw_end: true,
                editing: false,
            })
        };
        let mut pending = card(Some(7));
        dismiss_paste_for(&mut pending, &[7]);
        assert!(pending.is_none(), "the pane the card was raised for");
        let mut pending = card(Some(7));
        dismiss_paste_for(&mut pending, &[7, 8]);
        assert!(pending.is_none(), "a tab close removes every pane in it");
        let mut pending = card(Some(7));
        dismiss_paste_for(&mut pending, &[8]);
        assert!(pending.is_some(), "a neighbour closing leaves this card up");
        let mut pending = card(None);
        dismiss_paste_for(&mut pending, &[7]);
        assert!(pending.is_some(), "a card with no pane id matches nothing");
        // a paste card is the same map: the pane id, not the kind
        let mut pending = card(Some(3));
        pending.as_mut().unwrap().kind = PendingKind::Paste;
        dismiss_paste_for(&mut pending, &[3]);
        assert!(pending.is_none());
    }

    #[test]
    fn paste_history_menu_lists_entries_newest_first_and_empty_is_a_card() {
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        app.open_paste_history_menu();
        assert!(app.palette.is_none());
        assert!(app.blocked_link.is_some(), "empty history explains itself");
        app.blocked_link = None;
        app.paste_history.remember("first");
        app.paste_history.remember("second");
        app.open_paste_history_menu();
        let p = app.palette.as_ref().expect("the history menu opens");
        assert_eq!(p.mode, PaletteMode::PasteHistory);
        assert_eq!(p.extras.len(), 2);
        assert!(p.extras[0].0 == PaletteRow::PasteHistoryEntry("second".into()));
        assert_eq!(p.extras[0].1, "second");
        let hit = app.palette_rows("fir");
        assert_eq!(hit.len(), 1);
        assert!(hit[0].0 == PaletteRow::PasteHistoryEntry("first".into()));
    }

    #[test]
    fn the_transform_menu_lists_every_transform() {
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        app.open_paste_transform_menu();
        let p = app.palette.as_ref().expect("the transform menu opens");
        assert_eq!(p.mode, PaletteMode::PasteTransform);
        assert_eq!(p.extras.len(), paste::Transform::ALL.len());
        assert!(p.extras[0].0 == PaletteRow::PasteTransform(paste::Transform::Base64Encode));
    }

    #[test]
    fn the_sftp_host_picker_maps_hosts_to_browser_rows() {
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        app.open_sftp_hosts();
        assert!(app.palette.is_none());
        assert!(app.blocked_link.is_some(), "no hosts explains itself");
        app.blocked_link = None;
        let cfg = config::UserConfig {
            ssh_hosts: vec!["example.com".into()],
            ..Default::default()
        };
        let mut app = App::new(test_proxy(), cfg, None, None);
        app.open_sftp_hosts();
        let p = app.palette.as_ref().expect("the host picker opens");
        assert_eq!(p.mode, PaletteMode::SftpHosts);
        assert!(p
            .extras
            .iter()
            .any(|(row, _)| *row == PaletteRow::SftpHost("example.com".into())));
    }

    #[test]
    fn a_listing_reply_updates_the_browser_and_reopens_the_palette() {
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        app.sftp = Some(SftpBrowser {
            token: "example.com".into(),
            identity: ssh::IdentityChoice::Default,
            cwd: String::new(),
            entries: Vec::new(),
            names: Vec::new(),
            busy: true,
            answers: askpass::Kept::default(),
            listing: None,
        });
        app.sftp_gen = 1;
        let uploads = |app: &App| {
            let rows = app.sftp_rows();
            rows.iter().any(|(row, _)| *row == PaletteRow::SftpUpload)
        };
        // no listing yet: nobody knows which names an upload would replace
        app.sftp.as_mut().unwrap().busy = false;
        assert!(!uploads(&app));
        app.sftp.as_mut().unwrap().busy = true;
        // the row that says it is working is still on screen
        app.reopen_sftp_palette();
        app.sftp_reply(SftpReply {
            gen: 1,
            run: 0,
            logged_in: true,
            op: sftp::Op::List,
            ok: true,
            stdout: "sftp> pwd\nRemote working directory: /home/u\n\
sftp> ls -la\n\
drwxr-xr-x    2 u g        4096 Jan  1 12:00 docs\n\
-rw-r--r--    1 u g           5 Jan  1 12:00 a.txt\n"
                .into(),
            stderr: String::new(),
        });
        let b = app.sftp.as_ref().expect("the browser stays");
        assert!(!b.busy);
        assert_eq!(b.cwd, "/home/u");
        assert_eq!(b.entries.len(), 2);
        assert_eq!(b.names, ["docs", "a.txt"]);
        assert!(uploads(&app));
        let p = app.palette.as_ref().expect("the listing reopens");
        assert_eq!(p.mode, PaletteMode::Sftp);
        assert!(p
            .extras
            .iter()
            .any(|(row, _)| *row == PaletteRow::SftpDir("docs".into())));
        assert!(p
            .extras
            .iter()
            .any(|(row, _)| *row == PaletteRow::SftpFile("a.txt".into())));
        // a stale generation touches nothing
        app.palette = None;
        app.sftp_reply(SftpReply {
            gen: 0,
            run: 0,
            logged_in: true,
            op: sftp::Op::List,
            ok: true,
            stdout: "Remote working directory: /elsewhere\n".into(),
            stderr: String::new(),
        });
        assert_eq!(app.sftp.as_ref().unwrap().cwd, "/home/u");
        assert!(app.palette.is_none());
    }

    #[test]
    fn a_browser_out_of_sight_ends_with_its_password() {
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        let answers = askpass::Kept::default();
        let kept = std::sync::Arc::downgrade(&answers);
        app.sftp = Some(SftpBrowser {
            token: "example.com".into(),
            identity: ssh::IdentityChoice::Default,
            cwd: "/home/u".into(),
            entries: Vec::new(),
            names: Vec::new(),
            busy: true,
            answers,
            listing: None,
        });
        app.end_sftp_out_of_sight();
        assert!(app.sftp.is_some(), "a batch is still running");
        app.sftp.as_mut().unwrap().busy = false;
        app.reopen_sftp_palette();
        app.end_sftp_out_of_sight();
        assert!(app.sftp.is_some());
        app.palette = None; // a click beside it
        app.end_sftp_out_of_sight();
        assert!(app.sftp.is_none() && kept.upgrade().is_none());
    }

    #[test]
    fn a_failed_batch_is_an_error_card_and_the_browser_survives() {
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        app.sftp = Some(SftpBrowser {
            token: "example.com".into(),
            identity: ssh::IdentityChoice::Default,
            cwd: "/home/u".into(),
            entries: Vec::new(),
            names: Vec::new(),
            busy: true,
            answers: askpass::Kept::default(),
            listing: None,
        });
        app.sftp_gen = 1;
        app.sftp_reply(SftpReply {
            gen: 1,
            run: 0,
            logged_in: true,
            op: sftp::Op::List,
            ok: false,
            stdout: String::new(),
            stderr: "Permission denied (publickey).\n".into(),
        });
        assert!(!app.sftp.as_ref().unwrap().busy);
        let card = app.blocked_link.as_ref().expect("the failure is a card");
        assert!(card.is_app_error);
        assert!(card.shown.contains("Permission denied"));
    }

    #[test]
    fn the_telnet_input_offers_only_safe_targets() {
        assert!(telnet_rows("").is_empty());
        assert!(telnet_rows("bad host").is_empty());
        assert!(telnet_rows("-evil").is_empty());
        let rows = telnet_rows("example.com:2323");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].0 == PaletteRow::TelnetConnect("example.com:2323".into()));
        let rows = telnet_rows("example.com");
        assert!(rows[0].0 == PaletteRow::TelnetConnect("example.com:23".into()));
    }

    #[test]
    fn the_forwards_menu_lists_valid_specs_and_the_config_row() {
        let cfg = config::UserConfig {
            ssh_forwards: vec![
                forwards::Spec {
                    host: "db.example.com".into(),
                    listen_port: 5432,
                    target_port: 5432,
                    ..Default::default()
                },
                // invalid: no listen port — skipped, not a broken toggle
                forwards::Spec {
                    host: "db.example.com".into(),
                    target_port: 5432,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut app = App::new(test_proxy(), cfg, None, None);
        app.open_forwards_menu();
        let p = app.palette.as_ref().expect("the forwards menu opens");
        assert_eq!(p.mode, PaletteMode::Forwards);
        assert_eq!(p.extras.len(), 2);
        assert!(p.extras[0].0 == PaletteRow::ForwardToggle(0));
        assert!(p.extras[0].1.contains("5432"));
        assert!(p.extras[0].1.starts_with("▶ "));
        assert!(p.extras[1].0 == PaletteRow::OpenSshHostsConfig);
        let spec = app.config.ssh_forwards[0].clone();
        assert!(!app.forward_running(&spec));
        // stopping a forward that is not running is a quiet no-op
        app.stop_forward(&spec);
        assert!(app.forwards.is_empty());
    }

    #[test]
    fn a_dropped_ssh_pane_raises_a_reconnect_card_that_holds_the_command() {
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        app.raise_ssh_reconnect_card(
            7,
            r#""C:\Windows\System32\OpenSSH\ssh.exe" -- example.com"#.into(),
        );
        let p = app.pending_paste.as_ref().expect("the card is up");
        assert_eq!(p.kind, PendingKind::Reconnect);
        assert_eq!(p.pane, Some(7));
        assert!(p.text.contains("example.com"));
        assert!(p.reason.contains("example.com"));
        // a reconnect decision is not an editable payload
        assert!(!p.editable());
    }

    #[test]
    fn the_control_list_describes_tabs_and_panes_and_targets_are_validated() {
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        let (session, _) =
            term::Session::headless(TermSize { cols: 40, rows: 12 }, app.proxy.clone(), 0);
        app.tabs.push(Tab {
            panes: vec![Pane {
                id: 0,
                session,
                frame: pane_frame::PaneFrame::new(),
                visual_selection: None,
                command: "pwsh".into(),
                profile: None,
                last_output: None,
                progress: None,
                status: None,
                issues: Vec::new(),
                pass_lock: false,
                awake: awake::Wish::Nothing,
                ended: None,
                born: Instant::now(),
                mux: None,
            }],
            layout: layout::Node::single(),
            focused: 0,
            title: "t".into(),
            name: None,
            attention: false,
            broadcast: false,
            zoomed: false,
            group: 0,
            profile: None,
            color: None,
        });
        let v = app.ctl_list();
        assert_eq!(v["tabs"][0]["index"], serde_json::json!(0));
        assert_eq!(v["tabs"][0]["focused"], true);
        assert_eq!(v["tabs"][0]["panes"][0]["command"], "pwsh");
        assert_eq!(v["tabs"][0]["panes"][0]["id"], serde_json::json!(0));
        assert_eq!(v["tabs"][0]["panes"][0]["focused"], true);
        // an out-of-range target is an error, not a clamp
        assert!(app.ctl_target(0, Some(0)).is_ok());
        assert!(app.ctl_target(0, None).is_ok());
        assert!(app.ctl_target(1, None).is_err());
        assert!(app.ctl_target(0, Some(1)).is_err());
    }

    #[test]
    fn the_upload_input_offers_the_typed_path_verbatim() {
        assert!(sftp_upload_rows("   ").is_empty());
        let rows = sftp_upload_rows(r"  C:\x\a.txt  ");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].0 == PaletteRow::SftpUploadPath(r"C:\x\a.txt".into()));
    }

    #[test]
    fn a_transform_needs_clipboard_text_and_never_writes_directly() {
        assert!(transformed_clipboard(paste::Transform::Base64Encode, None).is_err());
        assert!(
            transformed_clipboard(paste::Transform::Base64Encode, Some(String::new())).is_err()
        );
        let encoded =
            transformed_clipboard(paste::Transform::Base64Encode, Some("hi".into())).unwrap();
        assert_eq!(encoded, "aGk=");
        assert!(
            transformed_clipboard(paste::Transform::Base64Decode, Some("not base64!".into()))
                .is_err()
        );
        // the result waits on the confirm card like any other insert
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        app.insert_pending(encoded, paste::Transform::Base64Encode.label().to_string());
        let p = app
            .pending_paste
            .as_ref()
            .expect("the card holds the result");
        assert_eq!(p.kind, PendingKind::Paste);
        assert_eq!(p.text, "aGk=");
        assert!(!p.editing);
    }

    #[test]
    fn pre_send_edits_change_the_payload_and_keep_control_chars_out() {
        let mut card = PendingPaste {
            kind: PendingKind::Paste,
            pane: Some(1),
            text: "echo hi".into(),
            lines: 1,
            chars: 7,
            reason: "test".into(),
            lua: None,
            scroll: 0,
            saw_end: true,
            editing: true,
        };
        assert!(card.editable());
        // an escape sequence cannot ride an edit past the card preview
        card.edit_push("\u{1b}[31m");
        assert_eq!(card.text, "echo hi[31m");
        card.edit_push("\nnext\tline");
        assert_eq!(card.text, "echo hi[31m\nnext\tline");
        assert_eq!(card.lines, 2);
        assert_eq!(card.chars, card.text.chars().count());
        card.edit_backspace();
        assert!(card.text.ends_with("lin"));
        assert_eq!(card.chars, card.text.chars().count());
        // a Lua approval or a clipboard-read consent is a decision, not text
        card.kind = PendingKind::ApproveLua;
        assert!(!card.editable());
        card.kind = PendingKind::ReadClipboard;
        assert!(!card.editable());
    }

    #[test]
    fn a_plugin_card_shows_every_char_it_will_type() {
        // R-03: the whole payload, CRs visible, wrapped into card rows
        let send = format!("echo safe\r{}\rrm -rf x\r", "x".repeat(120));
        let rows = card_preview(PendingKind::Command, &send);
        let shown: String = rows.concat();
        assert!(shown.contains("rm -rf x"), "{shown}");
        assert_eq!(
            shown.matches('\u{240D}').count(),
            3,
            "every CR is shown as ␍"
        );
        assert!(rows.iter().all(|r| r.chars().count() <= CARD_ROW_CHARS));
        assert!(!shown.contains('…'), "nothing elided");
        // the cap keeps it to ten rows
        let max = "y".repeat(plugins::ACTION_SEND_MAX);
        assert!(card_preview(PendingKind::Command, &max).len() <= 10);
        // a paste keeps its one elided row
        assert_eq!(card_preview(PendingKind::Paste, &max).len(), 1);
    }

    #[test]
    fn plugin_actions_always_wait_for_the_confirm_card() {
        // BAYAN-007: even a one-word payload is held, and the card names it
        let p = plugin_pending("Build", "cargo build\r", Some(1));
        assert_eq!(p.text, "cargo build\r");
        assert_eq!(
            p.kind,
            PendingKind::Command,
            "a command, not a bracketed paste"
        );
        assert_eq!(p.pane, Some(1));
        assert!(p.reason.contains("Build"), "{}", p.reason);
        let p = plugin_pending("ls", "ls", Some(1));
        assert_eq!((p.lines, p.chars), (1, 2));
        // and its palette row is badged
        assert!(plugin_row_label("لصق").starts_with("إضافة — "));
    }

    #[test]
    fn chrome_text_shows_spoofing_characters_as_markers() {
        // BAYAN-012
        let shown = chrome_text("rm -rf \u{202E}txt.exe");
        assert!(!shown.contains('\u{202E}'), "{shown}");
        assert!(shown.contains("<RLO>"), "{shown}");
        let long = "x".repeat(1000);
        assert!(chrome_text(&long).chars().count() <= CHROME_TEXT_MAX + 1);
    }

    #[test]
    fn posh_previews_render_the_selected_theme_first() {
        // BAYAN-006
        // R-04: eager rows all run; a burst of highlights runs only the last
        let r = |i: usize, eager: bool| (i, format!("t{i}"), eager);
        let (got, dropped) = collapse_posh_requests(vec![
            r(3, true),
            r(1, true),
            r(4, false),
            r(5, false),
            r(6, false),
        ]);
        let got: Vec<usize> = got.into_iter().map(|x| x.0).collect();
        assert_eq!(got, vec![3, 1, 6]);
        assert_eq!(dropped, vec![4, 5]);
        let (empty, none) = collapse_posh_requests(Vec::new());
        assert!(empty.is_empty());
        assert!(none.is_empty());
        // the same row kept later in the burst is not reported as dropped
        let (kept, dropped) = collapse_posh_requests(vec![
            (1, "t1".into(), false),
            (2, "t2".into(), false),
            (1, "t1".into(), false),
        ]);
        assert_eq!(
            kept.into_iter().map(|row| row.0).collect::<Vec<_>>(),
            vec![1]
        );
        assert_eq!(dropped, vec![2]);
        // a highlight asks once; a second pass while it is in flight does not
        let mut asked = vec![false, false];
        assert!(claim_posh_preview(&mut asked, false, 1));
        assert!(!claim_posh_preview(&mut asked, false, 1));
        assert!(claim_posh_preview(&mut asked, false, 0));
        assert!(!claim_posh_preview(&mut asked, true, 0));
    }

    #[test]
    fn a_skipped_highlight_can_be_asked_again() {
        // B-1: highlight 1, then 2, then 3 in one burst. Collapse keeps only
        // 3. Coming back to 1 must request a preview; 3 stays in flight.
        let mut asked = vec![false; 4];
        let mut burst = Vec::new();
        for i in 1..=3 {
            assert!(claim_posh_preview(&mut asked, false, i), "highlight {i}");
            burst.push((i, format!("t{i}"), false));
        }
        assert!(
            !claim_posh_preview(&mut asked, false, 1),
            "the claim is held until the worker says the row did not run"
        );
        let (kept, dropped) = collapse_posh_requests(burst);
        assert_eq!(
            kept.into_iter().map(|row| row.0).collect::<Vec<_>>(),
            vec![3]
        );
        assert_eq!(dropped, vec![1, 2]);
        let arrived = vec![false; asked.len()];
        assert!(
            !release_dropped_posh(&mut asked, &arrived, &dropped, 3),
            "the row the burst kept needs nothing new"
        );
        assert!(
            claim_posh_preview(&mut asked, false, 1),
            "returning to a skipped row requests its preview"
        );
        assert!(
            !claim_posh_preview(&mut asked, false, 3),
            "the highlight still in flight is not started again"
        );
        // already back on the skipped row when the notice arrives
        let mut asked = vec![false, true, true, true];
        assert!(release_dropped_posh(&mut asked, &arrived, &dropped, 1));
        assert!(!asked[1]);
        assert!(asked[3]);
        // a preview that did arrive is not forgotten
        let mut asked = vec![true];
        assert!(!release_dropped_posh(&mut asked, &[true], &[0], 0));
        assert!(asked[0]);
    }

    #[test]
    fn restored_sessions_are_capped() {
        // BAYAN-014: a sane bound, not "every tab in the file"
        const { assert!(MAX_RESTORED_TABS >= 4 && MAX_RESTORED_TABS <= 32) };
        const { assert!(MAX_PANES_PER_TAB >= 4 && MAX_PANES_PER_TAB <= 32) };
    }

    #[test]
    fn closed_tabs_are_capped_and_come_back_as_shells_only() {
        let closed = |shell: &str| ClosedTab {
            saved: SavedTab {
                cwds: vec![None],
                weights: vec![1.0],
                orientation: 0,
                focused: 0,
                layout: None,
                name: Some("server".into()),
                group: 0,
                color: None,
                shells: vec![Some(shell.into())],
            },
            group: 0,
            group_name: None,
            profiles: Vec::new(),
        };
        let mut kept = Vec::new();
        for n in 0..MAX_CLOSED_TABS + 3 {
            remember_closed_tab(&mut kept, closed(&n.to_string()));
        }
        assert_eq!(kept.len(), MAX_CLOSED_TABS);
        let last = MAX_CLOSED_TABS + 2;
        assert_eq!(kept.last().unwrap().saved.shells[0], Some(last.to_string()));
        // a command, or a server, gives way to the default shell
        assert!(closed("cmd.exe").comes_back_whole("powershell.exe", &[]));
        assert!(closed("nu.exe").comes_back_whole("nu.exe", &[]));
        for other in ["npm run deploy", "ssh.exe me@server"] {
            assert!(!closed(other).comes_back_whole("cmd.exe", &[]));
            assert_eq!(
                restored_shell(Some(other.into()), "cmd.exe", &[]),
                "cmd.exe"
            );
        }
    }

    #[test]
    fn a_failed_first_shell_does_not_rewrite_the_previous_tab() {
        // N-05: spawn failure must not lend this saved tab to the one before it
        let failed = plan_restored_tab(false, 4, 3);
        assert!(!failed.apply);
        assert_eq!(failed.extra, 0);
        // and a tab that did start still stops at the same cap as split()
        let full = plan_restored_tab(true, MAX_PANES_PER_TAB, 5);
        assert!(full.apply);
        assert_eq!(full.extra, 0);
        let fresh = plan_restored_tab(true, 1, 100);
        assert!(fresh.apply);
        assert_eq!(fresh.extra, MAX_PANES_PER_TAB - 1);
        assert_eq!(plan_restored_tab(true, MAX_PANES_PER_TAB - 2, 3).extra, 2);
        assert_eq!(plan_restored_tab(true, 0, 2).extra, 2);
    }

    #[test]
    fn search_seed_is_bounded_literal_and_restores_claude_arabic() {
        assert_eq!(selection_search_query(Some("a.b(c)"), false), "a.b(c)");
        assert_eq!(selection_search_query(Some("ابحرم"), true), "مرحبا");
        for text in [
            "one\ntwo".to_string(),
            "one\rtwo".to_string(),
            "x".repeat(257),
        ] {
            assert!(selection_search_query(Some(&text), false).is_empty());
        }
        assert!(selection_search_query(None, false).is_empty());
        let seed = SearchState::from_selection(Some("ابحرم"), true);
        assert_eq!(seed.query, "مرحبا");
        let size = TermSize { cols: 40, rows: 3 };
        let mut t = alacritty_terminal::term::Term::new(
            alacritty_terminal::term::Config::default(),
            &size,
            alacritty_terminal::event::VoidListener,
        );
        let mut parser: alacritty_terminal::vte::ansi::Processor =
            alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut t, "ابحرم\r\n".as_bytes());
        assert!(
            find_match(
                &mut t,
                seed.selected_needle.as_deref().unwrap(),
                &None,
                Direction::Left
            )
            .is_some(),
            "the readable seed must still search Claude's source cells"
        );
    }

    #[test]
    fn keyboard_zoom_uses_physical_keys_and_leaves_altgr_alone() {
        use winit::keyboard::{KeyCode, PhysicalKey};
        for code in [KeyCode::Equal, KeyCode::NumpadAdd] {
            assert_eq!(
                keyboard_zoom(PhysicalKey::Code(code), true, false, true),
                Some(1)
            );
            assert_eq!(
                keyboard_zoom(PhysicalKey::Code(code), true, true, false),
                None
            );
        }
        assert_eq!(
            keyboard_zoom(PhysicalKey::Code(KeyCode::Minus), true, false, false),
            Some(-1)
        );
        assert_eq!(
            keyboard_zoom(PhysicalKey::Code(KeyCode::Minus), true, false, true),
            None
        );
        assert_eq!(
            keyboard_zoom(
                PhysicalKey::Code(KeyCode::NumpadSubtract),
                false,
                false,
                false
            ),
            None
        );
    }

    #[test]
    fn palette_profiles_and_copy_targets_keep_exact_payloads() {
        let shells = vec![shells::Shell {
            name: "طرفية تجريبية".into(),
            command: "cmd.exe".into(),
            ..shells::Shell::default()
        }];
        let spans = vec![link::LinkSpan {
            start_col: 2,
            end_col: 20,
            kind: link::LinkKind::Url {
                uri: "https://example.org/ملف".into(),
            },
        }];
        let rows = palette_extras(&shells, &spans, &[]);
        assert!(rows.iter().any(
            |(r, label)| matches!(r, PaletteRow::Shell(cmd) if cmd == "cmd.exe")
                && label.contains("طرفية تجريبية")
        ));
        assert!(rows.iter().any(
            |(r, _)| matches!(r, PaletteRow::CopyText(text) if text == "https://example.org/ملف")
        ));
    }

    #[test]
    fn pinned_favorite_commands_come_first_and_skip_blank_rows() {
        let favorites = vec!["cargo test".to_string(), "   ".to_string()];
        let rows = palette_extras(&[], &[], &favorites);
        assert!(rows[0].0 == PaletteRow::FavoriteCommand("cargo test".into()));
        assert!(rows[0].1.contains("cargo test"));
        assert!(rows[0].1.contains("★"));
        assert!(
            rows.iter()
                .filter(|(r, _)| matches!(r, PaletteRow::FavoriteCommand(_)))
                .count()
                == 1
        );
    }

    #[test]
    fn pinned_profiles_come_first_and_are_not_repeated_as_plain_shell_rows() {
        let pinned = shells::Shell {
            name: "Repo".into(),
            command: "pwsh.exe".into(),
            custom: true,
            pinned: true,
            color: Some((0x12, 0x34, 0x56)),
            ..shells::Shell::default()
        };
        let other = shells::Shell {
            name: "Dev".into(),
            command: "cmd.exe".into(),
            custom: true,
            ..shells::Shell::default()
        };
        let rows = palette_extras(&[pinned, other], &[], &[]);
        assert!(rows[0].0 == PaletteRow::PinnedTab("Repo".into()));
        assert!(rows[0].1.contains("Repo"));
        assert!(
            rows.iter()
                .filter(|(r, _)| matches!(r, PaletteRow::PinnedTab(_)))
                .count()
                == 1
        );
        assert!(rows
            .iter()
            .all(|(r, _)| *r != PaletteRow::Shell("Repo".into())));
        assert!(rows
            .iter()
            .any(|(r, _)| *r == PaletteRow::Shell("Dev".into())));
    }

    #[test]
    fn palette_copy_list_is_bounded_deduplicated_and_has_safe_labels() {
        let span = link::LinkSpan {
            start_col: 0,
            end_col: 9,
            kind: link::LinkKind::Osc {
                uri: "https://example.org/\u{202e}x".into(),
                shown: "x".into(),
            },
        };
        let rows = palette_extras(&[], &vec![span; 200], &[]);
        let copies: Vec<_> = rows
            .iter()
            .filter(|(r, _)| matches!(r, PaletteRow::CopyText(_)))
            .collect();
        assert_eq!(copies.len(), 1);
        assert!(!copies[0].1.contains('\u{202e}'));
        let spans: Vec<_> = (0..200)
            .map(|n| link::LinkSpan {
                start_col: 0,
                end_col: 9,
                kind: link::LinkKind::File {
                    path: format!("file{n}.rs"),
                    line: 0,
                    col: None,
                },
            })
            .collect();
        let rows = palette_extras(&[], &spans, &[]);
        assert_eq!(
            rows.iter()
                .filter(|(r, _)| matches!(r, PaletteRow::CopyText(_)))
                .count(),
            100
        );
    }

    #[test]
    fn dismissing_guard_consumes_its_release_even_after_the_modal_is_gone() {
        let mut pending = true;
        assert!(!consume_guard_release(
            &mut pending,
            ElementState::Released,
            MouseButton::Right
        ));
        assert!(pending);
        assert!(consume_guard_release(
            &mut pending,
            ElementState::Released,
            MouseButton::Left
        ));
        assert!(!pending);
        assert!(!consume_guard_release(
            &mut pending,
            ElementState::Released,
            MouseButton::Left
        ));
    }

    #[test]
    fn a_new_press_cancels_a_release_left_over_from_a_dismissed_modal() {
        let mut pending = true;
        assert!(!consume_guard_release(
            &mut pending,
            ElementState::Pressed,
            MouseButton::Left
        ));
        assert!(
            !pending,
            "a new press must not inherit the old modal's release suppression"
        );
        assert!(!consume_guard_release(
            &mut pending,
            ElementState::Released,
            MouseButton::Left
        ));
    }

    #[test]
    fn blur_drops_keys_whose_press_was_swallowed() {
        use winit::keyboard::{KeyCode, PhysicalKey};
        let key = PhysicalKey::Code(KeyCode::KeyC);
        let mut held = vec![key];
        blur_forgets_held_keys(false, &mut held);
        assert!(held.is_empty());
        held.push(key);
        blur_forgets_held_keys(true, &mut held);
        assert_eq!(held, vec![key]);
    }

    #[test]
    fn settings_step_from_the_nearest_preset_and_stop_at_the_ends() {
        let steps = [0, 4, 8, 12];
        assert_eq!(step_preset(&steps, 4, 1), 8);
        assert_eq!(step_preset(&steps, 5, -1), 4); // 5 snaps to 8, then down
        assert_eq!(step_preset(&steps, 12, 1), 12);
        assert_eq!(step_preset(&steps, 0, -1), 0);
        assert_eq!(step_preset(&steps, 99, -1), 8); // past the end: last, then down
    }

    #[test]
    fn osc52_pane_is_focused() {
        // active tab's focused pane is index 1 (id 20). Id 10 is the other split.
        let tabs: [(usize, &[u64]); 2] = [(1, &[10, 20]), (0, &[30])];
        assert!(super::osc52_pane_is_focused(&tabs, 0, 20));
        assert!(
            !super::osc52_pane_is_focused(&tabs, 0, 10),
            "unfocused split"
        );
        assert!(
            !super::osc52_pane_is_focused(&tabs, 0, 30),
            "background tab"
        );
        assert!(!super::osc52_pane_is_focused(&tabs, 5, 20), "no such tab");
        let past_end: [(usize, &[u64]); 1] = [(3, &[1])];
        assert!(
            !super::osc52_pane_is_focused(&past_end, 0, 1),
            "focused index past the end"
        );
    }

    #[test]
    fn menu_rows_show_their_live_shortcut() {
        let cfg = config::UserConfig::default();
        let map = keybinds::effective_map(&cfg);
        let split = row_shortcut(&map, &PaletteRow::Builtin(keybinds::Action::SplitH));
        assert_eq!(split, keybinds::Action::SplitH.default_chord().display());
        assert!(split.contains("Ctrl"), "{split}");
        // rows that are not actions have no shortcut
        assert_eq!(row_shortcut(&map, &PaletteRow::CopyText("x".into())), "");
        // a rebinding shows up in the menu
        let mut binds = std::collections::HashMap::new();
        binds.insert("split-h".to_string(), "ctrl+alt+h".to_string());
        let cfg = config::UserConfig {
            keybinds: Some(binds),
            ..Default::default()
        };
        let map = keybinds::effective_map(&cfg);
        assert_eq!(
            row_shortcut(&map, &PaletteRow::Builtin(keybinds::Action::SplitH)),
            keybinds::Chord::parse("ctrl+alt+h").unwrap().display()
        );
    }

    #[test]
    fn the_context_menu_uses_the_action_labels() {
        let rows = context_menu_rows(true, 2, false, false, true);
        let label = |a: keybinds::Action| {
            rows.iter()
                .find(|(r, _)| r == &PaletteRow::Builtin(a))
                .map(|(_, s)| s.as_str())
                .unwrap()
        };
        assert_eq!(
            label(keybinds::Action::Paste),
            keybinds::Action::Paste.label()
        );
        // under its icon, where a long name has no room
        assert_eq!(label(keybinds::Action::Copy), "نسخ");
        assert_eq!(
            label(keybinds::Action::SelectAll),
            keybinds::Action::SelectAll.label()
        );
        assert_eq!(
            label(keybinds::Action::SplitV),
            keybinds::Action::SplitV.label()
        );
        assert_eq!(label(keybinds::Action::SplitV), "لوحة أسفل");
        assert_eq!(
            label(keybinds::Action::ZoomPane),
            keybinds::Action::ZoomPane.label()
        );
        let actions = rows
            .iter()
            .filter(|(r, _)| *r != PaletteRow::Separator)
            .count();
        // two more than it was: the history and theme menus each cost a row
        assert!(actions <= 15, "a short menu, even with a split: {actions}");
        assert!(
            rows.iter().any(|(r, _)| *r == PaletteRow::MoreCommands),
            "and a way to everything else"
        );
        let zoomed = context_menu_rows(false, 2, true, true, true);
        let zoom = zoomed
            .iter()
            .find(|(r, _)| r == &PaletteRow::Builtin(keybinds::Action::ZoomPane))
            .map(|(_, s)| s.as_str())
            .unwrap();
        assert!(zoom.starts_with("إلغاء "), "{zoom}");
        let cast = zoomed
            .iter()
            .find(|(r, _)| r == &PaletteRow::Builtin(keybinds::Action::Broadcast))
            .map(|(_, s)| s.as_str())
            .unwrap();
        assert!(cast.starts_with("إيقاف "), "{cast}");
    }

    #[test]
    fn cockpit_badges_track_identity_and_captured_issues() {
        let identity = shellintel::Identity {
            user: Some("ana".into()),
            host: Some("devbox".into()),
        };
        assert_eq!(session_status_badges(&identity, 0), " · ana@devbox");
        assert_eq!(session_status_badges(&identity, 2), " · ana@devbox · ⚠2");
        assert_eq!(
            session_status_badges(&shellintel::Identity::default(), 0),
            ""
        );
        assert_eq!(
            session_status_badges(&shellintel::Identity::default(), 1),
            " · ⚠1"
        );
    }

    #[test]
    fn a_saved_tree_restores_and_an_old_file_still_reads() {
        let mut tree = layout::Node::single();
        tree.split(0, Orientation::Row, 1);
        tree.split(1, Orientation::Column, 2);
        let st = SavedTab {
            cwds: vec![None, None, None],
            weights: Vec::new(),
            orientation: 0,
            focused: 0,
            layout: Some(tree.clone()),
            name: None,
            group: 0,
            color: None,
            shells: Vec::new(),
        };
        assert_eq!(restored_layout(&st, 3), tree);
        let (orientation, weights) = saved_split(&tree);
        assert_eq!(orientation, 0, "the root split is side by side");
        assert_eq!(weights.len(), 2);
        // a pane failed to respawn and the file kept the root axis: that
        // axis is the fallback, not a hard-coded row of equal panes
        let fallback = SavedTab {
            cwds: st.cwds.clone(),
            weights: weights.clone(),
            orientation,
            focused: st.focused,
            layout: Some(tree.clone()),
            name: st.name.clone(),
            group: 0,
            color: None,
            shells: Vec::new(),
        };
        assert_eq!(
            restored_layout(&fallback, 2),
            layout::Node::flat(Orientation::Row, &weights, 2)
        );
        // a save that dropped the axis (the old writer) still reads as a row
        assert_eq!(
            restored_layout(&st, 2),
            layout::Node::flat(Orientation::Row, &[], 2)
        );
        // a file from before nested splits: orientation + weights
        let old: SavedTab =
            serde_json::from_str(r#"{"cwds":[null,null],"weights":[3.0,1.0],"orientation":1}"#)
                .unwrap();
        assert_eq!(
            restored_layout(&old, 2),
            layout::Node::flat(Orientation::Column, &[3.0, 1.0], 2)
        );
        // and the split labels say which way they go
        assert_ne!(
            keybinds::Action::SplitH.label(),
            keybinds::Action::SplitV.label()
        );
    }

    #[test]
    fn jump_offset_walks_prompts() {
        use crate::scroll::jump_offset;
        // prompts at absolute lines 10, 40, 80; history 100, at the bottom
        let marks = [10usize, 40, 80];
        // viewport top = 100: previous prompt is 80 -> off = 100-80+1 = 21
        assert_eq!(jump_offset(&marks, 100, 0, -1), Some(21));
        // from there (top=79), previous is 40 -> off = 61
        assert_eq!(jump_offset(&marks, 100, 21, -1), Some(61));
        // and next from there, with 40 on the second row, is 80
        assert_eq!(jump_offset(&marks, 100, 61, 1), Some(21));
        // below the last prompt is the live screen, and nothing below that
        assert_eq!(jump_offset(&marks, 100, 21, 1), Some(0));
        assert_eq!(jump_offset(&marks, 100, 0, 1), None);
        // nothing above the very first prompt
        assert_eq!(jump_offset(&marks, 100, 91, -1), None);
        // no marks, no jump
        assert_eq!(jump_offset(&[], 100, 0, -1), None);
    }

    /// Command marks accumulate with exit codes through the OSC 133 stream.
    #[test]
    fn command_marks_record_prompts_and_exits() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        let size = TermSize { cols: 20, rows: 4 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        let mut meta = term::SessionMeta {
            prompt_nonce: "n0nce".into(),
            ..term::SessionMeta::default()
        };
        let mut carry = Vec::new();
        let feed = |p: &mut Processor,
                    t: &mut Term<VoidListener>,
                    m: &mut term::SessionMeta,
                    c: &mut Vec<u8>,
                    d: &[u8]| {
            term::process_chunk(p, t, m, c, d);
        };
        feed(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;A;n0nce\x07> ok\r\n",
        );
        feed(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;D;0;n0nce\x07",
        );
        feed(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;A;n0nce\x07> bad\r\n",
        );
        feed(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;D;1;n0nce\x07",
        );
        assert_eq!(meta.marks.len(), 2);
        assert_eq!(meta.marks[0].exit, Some(0));
        assert_eq!(meta.marks[1].exit, Some(1));
        assert!(meta.marks[1].abs > meta.marks[0].abs);
    }

    #[test]
    fn clamp_geometry_rescales_clamps_and_repositions() {
        let g = |x: i32, y: i32, w: u32, h: u32, scale: f32| WindowGeom {
            x,
            y,
            w,
            h,
            maximized: false,
            scale,
        };
        let primary = (0, 0, 1920u32, 1040u32);
        let left = (-1920, 0, 1920u32, 1080u32);
        // off-screen (unplugged second monitor) lands on the primary work area
        let fixed = clamp_geometry(g(-1920, 100, 1200, 800, 1.0), &[primary], 1.0);
        assert!(fixed.x >= 0 && fixed.y >= 0);
        assert!(fixed.x + fixed.w as i32 <= 1920);
        assert!(geometry_on_screen(fixed, &[primary]));
        // a live second monitor with a negative origin keeps the window there
        let kept = clamp_geometry(g(-1800, 100, 1200, 800, 1.0), &[primary, left], 1.0);
        assert_eq!((kept.x, kept.y), (-1800, 100));
        // oversized on its monitor: clamped to the work area, still grabbable
        let big = clamp_geometry(g(100, 100, 4000, 3000, 1.0), &[primary], 1.0);
        assert!(big.w <= 1920 && big.h <= 1040);
        assert!(big.x + big.w as i32 <= 1920 && big.y + big.h as i32 <= 1040);
        // DPI change: same logical size, new physical pixels (150% -> 100%)
        let dpi = clamp_geometry(g(100, 100, 1650, 1050, 1.5), &[primary], 1.0);
        assert_eq!((dpi.w, dpi.h), (1100, 700));
        // legacy files (scale 0) restore unscaled
        let legacy = clamp_geometry(g(100, 100, 1100, 700, 0.0), &[primary], 1.5);
        assert_eq!((legacy.w, legacy.h), (1100, 700));
        // no monitors at all: nothing to clamp against, no panic
        let none = clamp_geometry(g(-5000, -5000, 1100, 700, 1.0), &[], 1.0);
        assert_eq!((none.x, none.y), (-5000, -5000));
    }

    #[test]
    fn session_cwds_round_trip_and_legacy_and_corrupt() {
        let json = r#"{"tabs":[{"cwds":["C:\\proj",null],"weights":[1.0,1.0],
            "orientation":0,"focused":1,"shells":[null,"pwsh"]}],"active":0}"#;
        let s = parse_state(json).expect("modern file");
        assert_eq!(s.tabs[0].cwds, vec![Some("C:\\proj".into()), None]);
        assert_eq!(s.tabs[0].focused, 1);
        // the pre-M9 one-cwd-per-tab format still loads
        let legacy = parse_state(r#"{"tabs":["C:\\old",null],"active":1}"#).expect("legacy");
        assert_eq!(legacy.tabs.len(), 2);
        assert_eq!(legacy.tabs[0].cwds, vec![Some("C:\\old".into())]);
        assert_eq!(legacy.active, 1);
        // corrupt: None, never a panic — the caller starts one default tab
        assert!(parse_state("{ not json").is_none());
        assert!(parse_state(r#"{"tabs":"wrong"}"#).is_none());
        // a saved window geom without the new scale field loads as 0
        let win = parse_state(r#"{"tabs":[],"active":0,"window":{"x":1,"y":2,"w":300,"h":200}}"#)
            .expect("window geom");
        assert_eq!(win.window.unwrap().scale, 0.0);
    }

    #[test]
    fn window_geometry_restores_only_onto_a_live_monitor() {
        let primary = (0, 0, 2560u32, 1440u32);
        let second = (2560, 0, 1920u32, 1080u32);
        let g = |x, y| WindowGeom {
            x,
            y,
            w: 1100,
            h: 700,
            maximized: false,
            scale: 1.0,
        };
        assert!(geometry_on_screen(g(100, 100), &[primary]));
        // on the second monitor: fine while it is connected, not after
        assert!(geometry_on_screen(g(3000, 200), &[primary, second]));
        assert!(!geometry_on_screen(g(3000, 200), &[primary]));
        // mostly off the right edge, but 160px of the grab strip still reaches in
        assert!(geometry_on_screen(g(2400, 100), &[primary]));
        // only 60px in: not enough to grab — treat as off-screen
        assert!(!geometry_on_screen(g(2500, 100), &[primary]));
        // above the top: the title strip is unreachable
        assert!(!geometry_on_screen(g(100, -400), &[primary]));
        // a degenerate size is not worth restoring
        assert!(!geometry_on_screen(
            WindowGeom {
                w: 10,
                h: 10,
                ..g(0, 0)
            },
            &[primary]
        ));
        assert!(!geometry_on_screen(g(0, 0), &[]));
    }

    #[test]
    fn saved_state_round_trips_with_layout() {
        let s = SavedState {
            tabs: vec![SavedTab {
                color: None,
                cwds: vec![Some(r"C:\Users\Admin\Bayan".into()), None],
                weights: vec![3.0, 1.0],
                orientation: 1,
                focused: 1,
                layout: None,
                name: Some("خادم".into()),
                group: 0,
                shells: Vec::new(),
            }],
            active: 0,
            groups: Vec::new(),
            window: Some(WindowGeom {
                x: 40,
                y: 60,
                w: 1280,
                h: 800,
                maximized: true,
                scale: 1.0,
            }),
            window_id: None,
            others: Vec::new(),
        };
        let json = serde_json::to_string(&s).unwrap();
        let back = parse_state(&json).unwrap();
        assert_eq!(back.window, s.window, "geometry survives the round trip");
        // a pre-M34 file has no window field and must still parse
        let old = r#"{"tabs":[{"cwds":[null]}],"active":0}"#;
        assert_eq!(parse_state(old).unwrap().window, None);
        assert_eq!(back.tabs[0].cwds.len(), 2);
        assert_eq!(back.tabs[0].weights, vec![3.0, 1.0]);
        assert_eq!(back.tabs[0].orientation, 1);
        assert_eq!(back.tabs[0].focused, 1);
        // the pre-M9 format (one cwd per tab) still restores
        let legacy = r#"{"tabs":["C:\\x","C:\\y"],"active":1}"#;
        let back = parse_state(legacy).unwrap();
        assert_eq!(back.tabs.len(), 2);
        assert_eq!(back.tabs[0].cwds[0].as_deref(), Some(r"C:\x"));
        assert_eq!(back.active, 1);
        // a corrupt file must not crash restore (it falls back to one tab)
        assert!(parse_state("{broken").is_none());
    }

    #[test]
    fn ctrl_letter_decodes_windows_control_chars() {
        assert_eq!(ctrl_letter(&Key::Character("\u{6}".into())), Some('f')); // Ctrl+F
        assert_eq!(ctrl_letter(&Key::Character("\u{3}".into())), Some('c')); // Ctrl+C
        assert_eq!(ctrl_letter(&Key::Character("\u{16}".into())), Some('v')); // Ctrl+V
        assert_eq!(ctrl_letter(&Key::Character("F".into())), Some('f'));
        assert_eq!(ctrl_letter(&Key::Character("7".into())), None);
        assert_eq!(ctrl_letter(&Key::Named(NamedKey::Enter)), None);
    }

    #[test]
    fn click_tracker_counts_like_a_terminal() {
        let t0 = Instant::now();
        let mut c = ClickTracker::new();
        assert_eq!(c.click(t0, (5, 10)), 1);
        assert_eq!(c.click(t0 + Duration::from_millis(150), (5, 10)), 2); // word
        assert_eq!(c.click(t0 + Duration::from_millis(300), (5, 10)), 3); // line
                                                                          // a 4th quick click starts over
        assert_eq!(c.click(t0 + Duration::from_millis(450), (5, 10)), 1);
        // too slow -> single again
        assert_eq!(c.click(t0 + Duration::from_millis(2000), (5, 10)), 1);
        // different cell -> single
        assert_eq!(c.click(t0 + Duration::from_millis(2100), (9, 9)), 1);
    }

    /// Exercise the search core against a REAL emulator with real content —
    /// the GUI-free equivalent of Ctrl+F, Enter, Enter, Shift+Enter.
    /// Rows as Claude Code sent them, beside the same words typed at a shell.
    #[test]
    fn a_right_to_left_word_is_found_in_the_order_claude_sent_it() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
        let size = term::TermSize { cols: 40, rows: 6 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let text = "test 123 םלוע םולש\r\nםלוע test םולש\r\nשָׁלוֹם עולם\r\nملاعلاب ابحرم\r\nпривет мир";
        Processor::<StdSyncHandler>::new().advance(&mut t, text.as_bytes());
        let hits = |query: &str| {
            let pattern = claude_search_pattern(query);
            count_matches(
                &t,
                pattern.as_deref().unwrap_or(query),
                &None,
                pattern.is_some(),
            )
            .unwrap()
            .total
        };
        assert_eq!(hits("שלום עולם"), 2);
        assert_eq!(hits("שָׁלוֹם"), 3, "the points are no cells of their own");
        assert_eq!(hits("test עולם"), 1);
        assert_eq!(hits("مرحبا"), 1);
        assert_eq!(hits("привет"), 1);
        // outside Claude a word is not looked for backwards
        assert_eq!(count_matches(&t, "مرحبا", &None, false).unwrap().total, 0);
        assert_eq!(count_matches(&t, "שָׁלוֹם", &None, false).unwrap().total, 1);
    }

    #[test]
    fn search_finds_steps_and_wraps_on_a_real_term() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let size = TermSize { cols: 40, rows: 6 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        for line in ["alpha needle one", "plain line", "needle two", "tail"] {
            p.advance(&mut t, line.as_bytes());
            p.advance(&mut t, b"\r\n");
        }

        // Enter: nearest match above the bottom = "needle two" (row 2)
        let m1 = find_match(&mut t, "needle", &None, Direction::Left).expect("first match");
        assert_eq!(m1.start().line.0, 2);
        // Enter again: steps up to "needle one" (row 0)
        let m2 =
            find_match(&mut t, "needle", &Some(m1.clone()), Direction::Left).expect("second match");
        assert_eq!(m2.start().line.0, 0);
        // Enter once more: wraps around back to row 2
        let m3 = find_match(&mut t, "needle", &Some(m2.clone()), Direction::Left)
            .expect("wrapped match");
        assert_eq!(m3.start().line.0, 2);
        // Shift+Enter from the first hit walks back down
        let m4 = find_match(&mut t, "needle", &Some(m2), Direction::Right).expect("forward match");
        assert_eq!(m4.start().line.0, 2);
        // no hits -> None, and a regex-special query is treated literally
        assert!(find_match(&mut t, "absent", &None, Direction::Left).is_none());
        assert!(find_match(&mut t, "needle (", &None, Direction::Left).is_none());
    }

    /// Live search starts at the bottom of the CURRENT view and never
    /// scrolls: typing highlights what the user can see.
    #[test]
    fn live_search_highlights_the_current_view_without_scrolling() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let mut t = Term::new(
            Config::default(),
            &TermSize { cols: 40, rows: 4 },
            VoidListener,
        );
        let mut p: Processor = Processor::new();
        for line in [
            "needle top",
            "plain",
            "plain",
            "plain",
            "needle middle",
            "plain",
            "needle bottom",
        ] {
            p.advance(&mut t, line.as_bytes());
            p.advance(&mut t, b"\r\n");
        }
        t.scroll_display(alacritty_terminal::grid::Scroll::Delta(2));
        let off = t.grid().display_offset() as i32;
        let view_bottom = t.screen_lines() as i32 - 1 - off;
        let from = Point::new(Line(view_bottom), Column(39));
        let m = find_match_from(&mut t, "needle", &None, Direction::Left, false, Some(from))
            .expect("live hit");
        assert!(m.start().line.0 <= view_bottom);
        assert_eq!(m.start().line.0, 0); // "needle middle", the hit in view
        assert_eq!(t.grid().display_offset() as i32, off);
    }

    #[test]
    fn fuzzy_filter_ranks_substring_first_then_subsequence() {
        let rows = vec![
            (
                PaletteRow::CopyText("a".into()),
                "Search Project".to_string(),
            ),
            (PaletteRow::CopyText("b".into()), "Split Pane".to_string()),
            (PaletteRow::CopyText("c".into()), "Settings".to_string()),
        ];
        let got = filter_palette_rows(rows, "sp");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].1, "Split Pane");
        assert_eq!(got[1].1, "Search Project");
        // substring matches keep their category order and come first
        let rows = vec![
            (
                PaletteRow::CopyText("a".into()),
                "Settings Panel".to_string(),
            ),
            (PaletteRow::CopyText("b".into()), "Split Pane".to_string()),
        ];
        let got = filter_palette_rows(rows, "sp");
        assert_eq!(got[0].1, "Split Pane");
        assert_eq!(got[1].1, "Settings Panel");
        assert!(
            fuzzy_score("sp", "split pane").unwrap() > fuzzy_score("sp", "search project").unwrap()
        );
        assert!(fuzzy_score("xyz", "split pane").is_none());
        assert!(fuzzy_score("", "anything").is_some());
    }

    #[test]
    fn a_menu_opens_unselected_and_arrows_enter_at_the_near_end() {
        let all = [true; 5];
        assert_eq!(menu_view_sel(MENU_NO_SEL, 5), 5, "no row highlighted");
        assert_eq!(menu_view_sel(2, 5), 2);
        assert_eq!(menu_view_sel(9, 5), 4, "clamped");
        assert_eq!(menu_arrow_sel(MENU_NO_SEL, 1, &all), 0);
        assert_eq!(menu_arrow_sel(MENU_NO_SEL, -1, &all), 4);
        assert_eq!(menu_arrow_sel(0, -1, &all), 4, "wraps");
        assert_eq!(menu_arrow_sel(MENU_NO_SEL, 1, &[]), MENU_NO_SEL);
    }

    /// The settings, the shortcuts and the cockpit were silent to a screen
    /// reader. Moving in them changes what it is told, and so the stamp.
    #[test]
    fn a_reader_is_told_where_the_keyboard_is_on_a_card() {
        let mut app = crate::scroll_app_tests::bare();
        app.renderer = Some(render::Renderer::new(1.0, &app.config, 0.0));
        lang::set(lang::Lang::En);
        assert!(app.reader_dialog().is_none());
        let quiet = app.reader_fp();
        app.settings = Some(0);
        let name = |app: &App| app.reader_dialog().expect("a card is open").name;
        assert_eq!(name(&app), "Appearance");
        app.settings_focus = Some(Spot::Part(Row::CursorBlink, 0));
        let before = app.reader_fp();
        assert_ne!(before, quiet);
        let first = name(&app);
        assert!(first.contains("off") || first.ends_with('✓'), "{first}");
        app.config.cursor_blink = Some(!first.ends_with('✓'));
        assert_ne!(name(&app), first, "the new value is said");
        assert_ne!(app.reader_fp(), before);
        app.settings_focus = Some(Spot::Part(Row::Theme, 0));
        assert!(name(&app).starts_with("Theme"), "{}", name(&app));
        app.settings = None;
        app.shortcuts = Some(ShortcutsState {
            sel: 0,
            capturing: false,
            flash: None,
        });
        let row = name(&app);
        assert!(row.contains("Ctrl+"), "{row}");
        lang::set(lang::Lang::Ar);
    }

    /// The lines of a split run to the window's edge and meet, and never
    /// touch a pane: one beside two stacked ones.
    #[test]
    fn divider_lines_join_and_stay_off_the_panes() {
        let (content, room, pad) = ((20, 60, 800, 600), 8, 14);
        let gaps = layout::Gaps {
            beside: 17,
            stacked: 17,
        };
        let mut tree = layout::Node::single();
        tree.split(0, Orientation::Row, 1);
        tree.split(1, Orientation::Column, 2);
        let lines: Vec<_> = (tree.dividers_spaced(content, gaps).iter())
            .map(|d| divider_line(d, content, room, pad))
            .collect();
        let [(ax, ay, aw, ah), (bx, by, bw, bh)] = lines[..] else {
            panic!("two lines: {lines:?}");
        };
        assert_eq!((aw, bh), (1, 1));
        assert_eq!((ay, ay + ah), (46, 674), "from edge to edge");
        assert_eq!((bx, bx + bw), (ax + aw, 834), "from the first line on");
        assert!(by > ay && by < ay + ah);
        for pane in tree.rects_spaced(content, 3, gaps) {
            assert!(lines.iter().all(|&l| !scrollbar::intersects(l, pane)));
        }
    }

    /// Phase 4a: arrows step over dividers in both directions, from the
    /// no-selection state and from a row, wrapping across the ends.
    #[test]
    fn menu_arrows_skip_separators() {
        // rows: 0 item, 1 divider, 2 item, 3 divider, 4 item
        let sel = [true, false, true, false, true];
        assert_eq!(menu_arrow_sel(MENU_NO_SEL, 1, &sel), 0);
        assert_eq!(menu_arrow_sel(MENU_NO_SEL, -1, &sel), 4);
        assert_eq!(menu_arrow_sel(0, 1, &sel), 2, "steps over the divider");
        assert_eq!(menu_arrow_sel(2, -1, &sel), 0);
        assert_eq!(menu_arrow_sel(4, 1, &sel), 0, "wraps over the end");
        assert_eq!(menu_arrow_sel(0, -1, &sel), 4);
        // a leading divider: enter lands on the first real row
        let lead = [false, true, true];
        assert_eq!(menu_arrow_sel(MENU_NO_SEL, 1, &lead), 1);
        assert_eq!(menu_arrow_sel(MENU_NO_SEL, -1, &lead), 2);
        // nothing selectable at all
        assert_eq!(menu_arrow_sel(MENU_NO_SEL, 1, &[false, false]), MENU_NO_SEL);
    }

    /// Phase 4a/4b/4c: the menu is grouped with dividers, Close pane sits
    /// alone at the bottom (via context_rows), Copy leads only with a
    /// selection, and Paste hides without clipboard text.
    #[test]
    fn context_menu_groups_and_gates() {
        let rows = context_menu_rows(true, 2, false, false, true);
        let seps: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, (r, _))| matches!(r, PaletteRow::Separator))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(seps.len(), 4, "five groups, four dividers");
        assert!(matches!(
            rows[0].0,
            PaletteRow::Builtin(keybinds::Action::Copy)
        ));
        assert!(
            !matches!(rows[0].0, PaletteRow::Separator),
            "no leading divider"
        );
        assert!(
            !matches!(rows.last().unwrap().0, PaletteRow::Separator),
            "no trailing divider"
        );
        for w in seps.windows(2) {
            assert!(w[1] > w[0] + 1, "no double divider");
        }
        // Paste present with clipboard text, absent without
        let has_paste = |rows: &[(PaletteRow, String)]| {
            rows.iter()
                .any(|(r, _)| matches!(r, PaletteRow::Builtin(keybinds::Action::Paste)))
        };
        assert!(has_paste(&rows));
        let empty = context_menu_rows(true, 2, false, false, false);
        assert!(!has_paste(&empty));
        // no selection: no Copy/CopyClean, SelectAll still offered
        let nosel = context_menu_rows(false, 1, false, false, true);
        assert!(!nosel
            .iter()
            .any(|(r, _)| matches!(r, PaletteRow::Builtin(keybinds::Action::Copy))));
        assert!(nosel
            .iter()
            .any(|(r, _)| matches!(r, PaletteRow::Builtin(keybinds::Action::SelectAll))));
        // a query drops the dividers
        let filtered = filter_palette_rows(rows, "split");
        assert!(!filtered
            .iter()
            .any(|(r, _)| matches!(r, PaletteRow::Separator)));
    }

    /// Phase 4d: the menu card stays inside a negative-origin monitor's
    /// work area (taskbar excluded), in window-local coordinates.
    #[test]
    fn menu_clamps_to_a_negative_origin_work_area() {
        let work = [(-1920, 0, 1920, 1040)];
        let at = clamp_menu_to_work(
            (1800.0, 1000.0),
            (340, 300),
            (-1920, 0),
            (1920, 1080),
            &work,
        );
        assert_eq!(at, (1580.0, 740.0));
        let at = clamp_menu_to_work((100.0, 100.0), (340, 300), (-1920, 0), (1920, 1080), &work);
        assert_eq!(at, (100.0, 100.0), "inside already: unchanged");
        let at = clamp_menu_to_work((1800.0, 1000.0), (340, 300), (0, 0), (1920, 1080), &[]);
        assert_eq!(at, (1580.0, 780.0), "no work area: window edge fallback");
    }

    /// Phase 4e: every Builtin menu row resolves to a chord in the default
    /// map — a future unbound action in the menu fails here.
    #[test]
    fn every_builtin_menu_row_has_a_default_chord() {
        let map = keybinds::effective_map(&crate::config::UserConfig::default());
        for (row, _) in context_menu_rows(true, 2, true, true, true) {
            if let PaletteRow::Builtin(a) = row {
                assert!(
                    map.iter().any(|(act, _)| *act == a),
                    "{a:?} in the menu but unbound"
                );
            }
        }
    }

    #[test]
    fn hint_labels_are_unique_and_prefix_free() {
        assert_eq!(hint_labels(3), vec!["a", "b", "c"]);
        for n in [26, 27, 30, 51, 52, 400, 675, 676] {
            let labels = hint_labels(n);
            assert_eq!(labels.len(), n);
            for (i, a) in labels.iter().enumerate() {
                for b in &labels[i + 1..] {
                    assert!(!b.starts_with(a.as_str()) && !a.starts_with(b.as_str()));
                }
            }
        }
        let singles = |n| hint_labels(n).iter().filter(|l| l.len() == 1).count();
        assert_eq!((singles(27), singles(52), singles(676)), (25, 24, 0));
    }

    #[test]
    fn a_hint_opens_links_and_copies_the_rest() {
        let span = link::LinkSpan {
            start_col: 0,
            end_col: 9,
            kind: link::LinkKind::Url {
                uri: "https://a.b".into(),
            },
        };
        let mut pick = link::Pick {
            start_col: 0,
            text: "https://a.b".into(),
            link: Some(span.clone()),
        };
        assert_eq!(hint_opens(&pick, false), Some(&span));
        assert_eq!(hint_opens(&pick, true), None, "a capital copies the link");
        pick.link = None;
        assert_eq!(hint_opens(&pick, false), None);
    }

    #[test]
    fn hint_letters_go_by_the_key_not_the_layout() {
        use winit::keyboard::{KeyCode, PhysicalKey};
        assert_eq!(hint_letter(PhysicalKey::Code(KeyCode::KeyT)), Some('t'));
        assert_eq!(hint_letter(PhysicalKey::Code(KeyCode::Digit1)), None);
        assert_eq!(hint_letter(PhysicalKey::Code(KeyCode::ShiftLeft)), None);
    }

    #[test]
    fn an_issue_location_joins_the_pane_folder_and_parses_like_a_link() {
        let span = issue_jump_span(Some(r"C:\proj"), "src/main.rs:10:5").expect("span");
        match span.kind {
            link::LinkKind::File { path, line, col } => {
                assert_eq!(path, r"C:\proj\src/main.rs");
                assert_eq!(line, 10);
                assert_eq!(col, Some(5));
            }
            _ => panic!("not a file span"),
        }
        assert!(issue_jump_span(Some(r"C:\proj"), "no location here").is_none());
        let abs = issue_jump_span(None, r"D:\x\y.rs:3").expect("absolute span");
        match abs.kind {
            link::LinkKind::File { path, line, .. } => {
                assert_eq!(path, r"D:\x\y.rs");
                assert_eq!(line, 3);
            }
            _ => panic!("not a file span"),
        }
    }

    #[test]
    fn regex_search_is_explicit_handles_errors_and_matches_real_history() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let mut t = Term::new(
            Config::default(),
            &TermSize { cols: 40, rows: 2 },
            VoidListener,
        );
        let mut parser: Processor = Processor::new();
        parser.advance(&mut t, "host 123\r\nمرحبا 456\r\ntail\r\n".as_bytes());
        assert!(find_match(&mut t, r"host \d+", &None, Direction::Left).is_none());
        let found = find_match_mode(&mut t, r"host \d+", &None, Direction::Left, true).unwrap();
        assert!(found.start().line.0 < 0, "must search scrollback too");
        assert!(find_match_mode(&mut t, r"مرحبا \d+", &None, Direction::Left, true).is_some());
        assert!(find_match_mode(&mut t, "[", &None, Direction::Left, true).is_none());
        let seed = SearchState::from_selection(Some("a.b"), false);
        assert!(!seed.regex, "selected text remains literal");
    }

    #[test]
    fn search_pasted_or_committed_text_is_bounded_and_never_submits_a_command() {
        let mut st = SearchState::from_selection(Some("old"), false);
        st.push("مرحبا\r\n\x03");
        assert_eq!(st.query, "oldمرحبا");
        assert!(st.selected_needle.is_none());
        st.push(&"س".repeat(5000));
        assert_eq!(st.query.chars().count(), 4096);
        st.push("extra");
        assert_eq!(st.query.chars().count(), 4096);
    }

    #[test]
    fn exported_history_keeps_logical_arabic_wraps_and_the_selection() {
        use alacritty_terminal::{
            event::VoidListener,
            selection::SelectionType,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let mut t = Term::new(
            Config::default(),
            &TermSize { cols: 12, rows: 2 },
            VoidListener,
        );
        let mut parser: Processor = Processor::new();
        parser.advance(&mut t, "مرحبا\r\nabcdefghijklmnop\r\nlast".as_bytes());
        t.selection = Some(Selection::new(
            SelectionType::Lines,
            Point::new(Line(0), Column(0)),
            Side::Left,
        ));
        let before = t.selection_to_string();
        let text = copyclean::history_text(&t, false);
        assert!(
            text.starts_with("مرحبا\nabcdefghijklmnop\nlast"),
            "{text:?}"
        );
        assert_eq!(t.selection_to_string(), before);
        assert!(!text.contains('\x1b'));
    }

    /// The bar's count on a real Term: literal and regex, the position of
    /// the current hit, and a pattern that does not compile.
    #[test]
    fn the_hit_count_follows_the_mode_and_the_current_hit() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let size = TermSize { cols: 40, rows: 6 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        for line in ["error 404 here", "ok", "error 500 there", "a.b", "axb"] {
            p.advance(&mut t, line.as_bytes());
            p.advance(&mut t, b"\r\n");
        }

        let m = find_match_mode(&mut t, "error [0-9]+", &None, Direction::Left, true)
            .expect("regex hit");
        assert_eq!(m.start().line.0, 2, "Enter finds the lower hit first");
        let c = count_matches(&t, "error [0-9]+", &Some(m), true).unwrap();
        assert_eq!((c.at, c.total, c.capped), (Some(2), 2, false));
        let none = count_matches(&t, "error [0-9]+", &None, true).unwrap();
        assert_eq!((none.at, none.total), (None, 2));

        // the same text is one literal hit and two regex hits
        assert_eq!(count_matches(&t, "a.b", &None, false).unwrap().total, 1);
        assert_eq!(count_matches(&t, "a.b", &None, true).unwrap().total, 2);
        assert_eq!(count_matches(&t, "absent", &None, false).unwrap().total, 0);

        // an unclosed group is a literal hit count of zero and a bad regex
        assert_eq!(count_matches(&t, "error (", &None, false).unwrap().total, 0);
        assert!(count_matches(&t, "error (", &None, true).is_none());
    }

    /// A screen of one-character hits stops at the cap and says so.
    #[test]
    fn the_hit_count_stops_at_the_cap() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let size = TermSize { cols: 80, rows: 30 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        for _ in 0..29 {
            p.advance(&mut t, "x ".repeat(39).as_bytes());
            p.advance(&mut t, b"\r\n");
        }
        let c = count_matches(&t, "x", &None, false).unwrap();
        assert_eq!((c.total, c.capped), (SEARCH_COUNT_CAP, true));
        let few = count_matches(&t, &"x ".repeat(20), &None, false).unwrap();
        assert!(!few.capped && few.total > 0);
    }

    #[test]
    fn the_search_bar_tail_names_the_count() {
        let c = |at, total, capped| SearchStatus::Counted(SearchCount { at, total, capped });
        lang::set(lang::Lang::En); // thread-local under cfg(test)
        assert_eq!(search_tail(SearchStatus::Idle), "");
        assert_eq!(search_tail(c(Some(2), 17, false)), "\u{2066}2/17\u{2069}");
        assert_eq!(search_tail(c(None, 1000, true)), "\u{2066}1000+\u{2069}");
        assert_eq!(search_tail(c(None, 0, false)), "no matches");
        assert_eq!(search_tail(SearchStatus::BadPattern), "invalid pattern");
        lang::set(lang::Lang::Ar);
        assert_eq!(search_tail(c(None, 0, false)), "لا نتائج");
    }

    #[test]
    fn an_administrator_window_starts_telnet_and_no_program() {
        let argv = |line: &str| line.split(' ').map(String::from).collect::<Vec<_>>();
        assert!(may_start(true, &argv("bayan.exe --telnet h 23")));
        assert!(!may_start(true, &argv("cmd.exe /c x")));
        assert!(!may_start(true, &argv("bayan.exe --telnet h 23 & calc")));
        assert!(may_start(false, &argv("cmd.exe /c x")));
    }

    #[test]
    fn a_new_window_keeps_the_elevation_rule_and_a_copy_keeps_its_shell() {
        assert_eq!(new_window_args(false), ["--new-window"]);
        assert_eq!(new_window_args(true), ["--elevated"]);
        // both are launches the parser accepts, and neither carries a
        // folder, a profile or a command
        for elevated in [false, true] {
            let cli::CliAction::Launch(launch) = cli::parse(new_window_args(elevated)).unwrap()
            else {
                panic!("not a launch");
            };
            assert_eq!(launch.elevated, elevated);
            assert!(launch.directory.is_none() && launch.command.is_none());
        }
        assert_eq!(
            duplicate_command("cmd.exe", false).as_deref(),
            Some("cmd.exe")
        );
        assert_eq!(duplicate_command("cmd.exe", true), None, "a mux pane");
        assert_eq!(duplicate_command("  ", false), None);
    }

    /// A background tab's shell exiting must not move focus to a different
    /// tab than the one the user was looking at.
    #[test]
    fn closing_a_lower_tab_slides_the_active_index_down() {
        // 4 tabs, looking at #2, tab #0 closes -> the same tab is now #1
        // and it is still the tab you see, so its search bar stays
        assert_eq!(active_after_remove(2, 0, 3), (1, false));
        // closing a higher tab leaves the index alone
        assert_eq!(active_after_remove(1, 3, 3), (1, false));
        // closing the active tab itself: clamp to the last remaining, and
        // the tab now shown is a different one (its search bar must go)
        assert_eq!(active_after_remove(2, 2, 2), (1, true));
        assert_eq!(active_after_remove(0, 0, 2), (0, true));
        assert_eq!(active_after_remove(5, 0, 0), (0, false));
    }

    /// Detaching a pane renumbers the source tab; focus follows the pane the
    /// user was on, or the nearest survivor when that pane itself leaves.
    #[test]
    fn detaching_a_pane_keeps_focus_on_the_right_survivor() {
        // a focus past the removal slides down one
        assert_eq!(focused_after_remove(2, 0, 2), 1);
        // a focus before the removal stays put
        assert_eq!(focused_after_remove(0, 2, 2), 0);
        // the removed pane was focused: fall to the nearest survivor
        assert_eq!(focused_after_remove(1, 1, 2), 1);
        assert_eq!(focused_after_remove(2, 2, 2), 1);
        assert_eq!(focused_after_remove(0, 0, 2), 0);
        assert_eq!(focused_after_remove(0, 0, 0), 0);
    }

    /// The toast trigger is untrusted output: a program can ask for
    /// attention in a loop, and one balloon per read chunk buries the
    /// notification centre under text Bayan appears to have written.
    #[test]
    fn pty_toasts_are_rate_limited() {
        let gap = std::time::Duration::from_secs(5);
        let t0 = Instant::now();
        assert!(toast_due(None, t0, gap), "the first one always fires");
        assert!(
            !toast_due(Some(t0), t0, gap),
            "a second one in the same instant does not"
        );
        assert!(!toast_due(
            Some(t0),
            t0 + std::time::Duration::from_millis(4999),
            gap
        ));
        assert!(
            toast_due(Some(t0), t0 + gap, gap),
            "exactly at the gap it fires again"
        );
        assert!(toast_due(
            Some(t0),
            t0 + std::time::Duration::from_secs(60),
            gap
        ));
    }

    #[test]
    fn step_point_walks_and_clamps() {
        let (cols, top, bottom) = (10, -100, 31);
        let p = Point::new(Line(0), Column(9));
        assert_eq!(
            step_point(p, cols, top, bottom, Direction::Right),
            Point::new(Line(1), Column(0))
        );
        let q = Point::new(Line(0), Column(0));
        assert_eq!(
            step_point(q, cols, top, bottom, Direction::Left),
            Point::new(Line(-1), Column(9))
        );
        // clamped at the extremes
        let end = Point::new(Line(bottom), Column(9));
        assert_eq!(step_point(end, cols, top, bottom, Direction::Right), end);
        let start = Point::new(Line(top), Column(0));
        assert_eq!(step_point(start, cols, top, bottom, Direction::Left), start);
    }
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    #[test]
    fn the_hint_line_counts_what_the_list_shows() {
        // The hint prints the length of the list Enter indexes into. That
        // list is Action::ALL (plugins add to it at runtime). A literal
        // count goes stale the moment an action is added.
        let n = keybinds::Action::ALL.len();
        assert_eq!(
            render::palette_hint(n),
            format!("{n} نتيجة · Enter تشغيل · ↑↓ تنقّل · Esc إغلاق"),
        );
        let extra = n + 1;
        assert_eq!(
            render::palette_hint(extra),
            format!("{extra} نتيجة · Enter تشغيل · ↑↓ تنقّل · Esc إغلاق"),
        );
        assert_eq!(render::palette_hint(0), "لا نتائج · Esc إغلاق");
    }
}

#[cfg(test)]
mod m38_tests {
    use super::*;

    #[test]
    fn tab_names_are_trimmed_capped_and_stripped_of_bidi_controls() {
        assert_eq!(clean_tab_name("  خادم الويب  "), Some("خادم الويب".into()));
        assert_eq!(clean_tab_name(""), None);
        assert_eq!(clean_tab_name("   "), None);
        // an override must not be able to reorder the tab bar around it
        assert_eq!(clean_tab_name("abc\u{202E}fed"), Some("abcfed".into()));
        assert_eq!(clean_tab_name("\u{2067}x\u{2069}"), Some("x".into()));
        assert_eq!(clean_tab_name("a\x1b[31mb\n"), Some("a[31mb".into()));
        let long = "ب".repeat(100);
        assert_eq!(clean_tab_name(&long).unwrap().chars().count(), TAB_NAME_MAX);
        // the digits stay digits: ١٧٥ is a name like any other
        assert_eq!(clean_tab_name("لوحة ١٧٥"), Some("لوحة ١٧٥".into()));
    }

    #[test]
    fn the_label_marks_broadcast_and_zoom() {
        assert_eq!(tab_label("Bayan", false, false, 0), "Bayan");
        assert_eq!(tab_label("Bayan", true, false, 0), "» Bayan");
        assert_eq!(tab_label("Bayan", false, false, 2), "Bayan +2");
        assert_eq!(tab_label("Bayan", true, false, 1), "» Bayan +1");
        // the password lock leads: it changes where a secret may go
        assert_eq!(tab_label("Bayan", false, true, 0), "🔒 Bayan");
        assert_eq!(tab_label("Bayan", true, true, 0), "🔒 » Bayan");
        assert_eq!(tab_log_label("Bayan".into(), false), "Bayan");
        assert_eq!(tab_log_label("Bayan".into(), true), "● Bayan");
        assert_eq!(tab_awake_label("Bayan".into(), false), "Bayan");
        assert_eq!(tab_awake_label("Bayan".into(), true), "☕ Bayan");
        assert_eq!(tab_pause_label("Bayan".into(), false), "Bayan");
        assert_eq!(tab_pause_label("Bayan".into(), true), "⏸ Bayan");
    }

    #[test]
    fn rename_rows_put_the_typed_name_first_and_always_offer_the_reset() {
        let rows = rename_rows(RenameTarget::Tab, " api ");
        assert_eq!(rows.len(), 2);
        assert!(rows[0].0 == PaletteRow::RenameTab(Some("api".into())));
        assert!(rows[1].0 == PaletteRow::RenameTab(None));
        // nothing typed: Enter restores the folder name
        let rows = rename_rows(RenameTarget::Tab, "");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].0 == PaletteRow::RenameTab(None));
        // the same shape for a group, through the same sanitizer
        let rows = rename_rows(RenameTarget::Group, " back\u{202E}end ");
        assert!(rows[0].0 == PaletteRow::RenameGroup(Some("backend".into())));
        assert!(rows[1].0 == PaletteRow::RenameGroup(None));
    }

    #[test]
    fn group_rows_offer_only_moves_that_change_something() {
        // one group: nothing to show or move into, only a new group
        let one = group_rows(&[(0, "مجموعة 1".into())], 0);
        assert_eq!(one.len(), 1);
        assert!(one[0].0 == PaletteRow::MoveToGroup(None));
        // three groups, the second on screen
        let g = [
            (0, "a".to_string()),
            (1, "b".to_string()),
            (2, "c".to_string()),
        ];
        let rows: Vec<PaletteRow> = group_rows(&g, 1).into_iter().map(|r| r.0).collect();
        assert!(
            rows == vec![
                PaletteRow::ShowGroup(0),
                PaletteRow::ShowGroup(2),
                PaletteRow::MoveToGroup(Some(0)),
                PaletteRow::MoveToGroup(Some(2)),
                PaletteRow::MoveToGroup(None),
                PaletteRow::OpenRenameGroup,
            ]
        );
    }

    #[test]
    fn each_panes_shell_round_trips_and_only_detectable_ones_come_back() {
        let installed = vec![shells::Shell {
            name: "PowerShell 7".into(),
            command: "pwsh.exe -NoLogo".into(),
            ..shells::Shell::default()
        }];
        let def = "C:\\PROGRA~1\\Git\\bin\\bash.exe --login -i";
        // all default: the field stays out of the file
        assert!(saved_shells([def, def].into_iter(), def).is_empty());
        let shells = saved_shells(["cmd.exe", def, "pwsh.exe -NoLogo"].into_iter(), def);
        assert_eq!(
            shells,
            vec![
                Some("cmd.exe".into()),
                None,
                Some("pwsh.exe -NoLogo".into())
            ]
        );
        let st = SavedState {
            tabs: vec![SavedTab {
                color: None,
                cwds: vec![None, None, None],
                weights: Vec::new(),
                orientation: 0,
                focused: 0,
                layout: None,
                name: None,
                group: 0,
                shells,
            }],
            active: 0,
            groups: Vec::new(),
            window: None,
            window_id: None,
            others: Vec::new(),
        };
        let back = parse_state(&serde_json::to_string(&st).unwrap()).unwrap();
        let got: Vec<String> = back.tabs[0]
            .shells
            .iter()
            .cloned()
            .map(|s| restored_shell(s, def, &installed))
            .collect();
        assert_eq!(got, vec!["cmd.exe", def, "pwsh.exe -NoLogo"]);
        // a file from before the field restores every pane on the default
        let old = parse_state(r#"{"tabs":[{"cwds":[null]}],"active":0}"#).unwrap();
        assert!(old.tabs[0].shells.is_empty());
        // a planted or hand-edited command is not run: the default is
        assert_eq!(
            restored_shell(Some("calc.exe".into()), def, &installed),
            def
        );
        assert_eq!(
            restored_shell(Some("cmd.exe /c del x".into()), def, &installed),
            def
        );
        assert_eq!(restored_shell(None, def, &installed), def);
    }

    #[test]
    fn removed_wsl_distribution_restores_the_default_shell() {
        assert_eq!(
            restored_shell(
                Some("wsl.exe -d Bayan-Removed-Distro".into()),
                "cmd.exe",
                &[]
            ),
            "cmd.exe"
        );
    }

    #[test]
    fn groups_round_trip_and_files_without_them_are_one_group() {
        let tab = |group| SavedTab {
            color: None,
            cwds: vec![None],
            weights: Vec::new(),
            orientation: 0,
            focused: 0,
            layout: None,
            name: None,
            group,
            shells: Vec::new(),
        };
        let s = SavedState {
            tabs: vec![tab(0), tab(1), tab(0)],
            active: 1,
            groups: vec![None, Some("docs".into())],
            window: None,
            window_id: None,
            others: Vec::new(),
        };
        let json = serde_json::to_string(&s).unwrap();
        let back = parse_state(&json).unwrap();
        let saved: Vec<usize> = back.tabs.iter().map(|t| t.group).collect();
        assert_eq!(saved, vec![0, 1, 0]);
        assert_eq!(back.groups, vec![None, Some("docs".to_string())]);
        // the first group's tabs write no `group` key at all
        assert_eq!(json.matches("\"group\"").count(), 1);
        // a file from before groups: every tab in the one group
        let old = parse_state(r#"{"tabs":[{"cwds":[null]},{"cwds":[null]}],"active":0}"#).unwrap();
        assert!(old.groups.is_empty());
        assert!(old.tabs.iter().all(|t| t.group == 0));
    }

    #[test]
    fn zoom_gives_the_focused_pane_everything_and_hides_the_rest() {
        let content = (10, 40, 1000, 600);
        let rects = zoom_rects(content, 3, 1);
        assert_eq!(
            rects.len(),
            3,
            "one rect per pane, so indices still line up"
        );
        assert_eq!(rects[1], content);
        assert!(!rect_visible(&rects[0]) && !rect_visible(&rects[2]));
        // a hidden rect is not a cell either
        assert_eq!(mouse::cell_at(15.0, 45.0, &[rects[0]], 8.0, 16.0), None);
        assert!(rect_visible(&content));
    }

    #[test]
    fn broadcast_reaches_every_other_pane_only_when_on() {
        assert!(broadcast_targets(false, false, 3, 0).is_empty());
        assert_eq!(broadcast_targets(true, false, 3, 1), vec![0, 2]);
        assert!(broadcast_targets(true, false, 1, 0).is_empty());
        // a password lock on the focused pane suspends broadcast entirely
        assert!(broadcast_targets(true, true, 3, 1).is_empty());
    }

    #[test]
    fn output_rows_map_to_grid_lines_and_drop_what_scrolled_away() {
        // 100 rows of history, nothing evicted: global row 100 is line 0
        assert_eq!(output_lines(100, 105, 0, 100, 30), Some((0, 4)));
        assert_eq!(output_lines(90, 95, 0, 100, 30), Some((-10, -6)));
        // 50 rows evicted past the cap: the same content moved up by 50
        assert_eq!(output_lines(150, 155, 50, 100, 30), Some((0, 4)));
        // still inside the scrollback: global row 10 is history line -30
        assert_eq!(output_lines(10, 60, 0, 40, 30), Some((-30, 19)));
        // 20 rows evicted: rows 0..20 are gone, so the block starts at the
        // top of what is left (line -40) instead of at line -50
        assert_eq!(output_lines(10, 80, 20, 40, 30), Some((-40, 19)));
        // wholly evicted, or empty
        assert_eq!(output_lines(0, 5, 20, 40, 30), None);
        assert_eq!(output_lines(7, 7, 0, 40, 30), None);
    }

    #[test]
    fn last_output_is_between_the_enter_and_the_next_prompt() {
        use term::CmdMark;
        let m = |abs, out| CmdMark {
            abs,
            exit: Some(0),
            out,
            cmd: "x".into(),
        };
        // prompt at 10, Enter on 10 -> output 11..20, prompt at 20 (idle)
        assert_eq!(
            term::last_output_range(&[m(10, Some(11)), m(20, None)], None),
            Some((11, 20))
        );
        // an empty Enter at 20 printed nothing: the block before still counts
        let marks = [m(10, Some(11)), m(20, Some(21)), m(21, None)];
        assert_eq!(term::last_output_range(&marks, None), Some((11, 20)));
        // a wrapped command: Enter on the prompt's third row
        assert_eq!(
            term::last_output_range(&[m(5, Some(8)), m(12, None)], None),
            Some((8, 12))
        );
        // no submitted command, or only the current prompt
        assert_eq!(
            term::last_output_range(&[m(3, None), m(9, None)], None),
            None
        );
        assert_eq!(term::last_output_range(&[m(3, Some(4))], None), None);
        assert_eq!(term::last_output_range(&[], None), None);
        // cmd's open prompt has no mark: its row ends the last output
        assert_eq!(
            term::last_output_range(&[m(3, Some(4))], Some(9)),
            Some((4, 9))
        );
    }

    #[test]
    fn the_arabic_font_cycler_rings_through_auto() {
        let c = vec!["Amiri".to_string(), "Cairo".to_string()];
        assert_eq!(step_arabic_font(&c, None, 1).as_deref(), Some("Amiri"));
        assert_eq!(
            step_arabic_font(&c, Some("Amiri"), 1).as_deref(),
            Some("Cairo")
        );
        assert_eq!(
            step_arabic_font(&c, Some("Cairo"), 1),
            None,
            "wraps to Auto"
        );
        assert_eq!(step_arabic_font(&c, None, -1).as_deref(), Some("Cairo"));
        assert_eq!(
            step_arabic_font(&c, Some("Gone"), 1).as_deref(),
            Some("Amiri")
        );
        assert_eq!(step_arabic_font(&[], None, 1), None, "nothing but Auto");
    }

    #[test]
    fn english_menus_and_cards_read_in_english() {
        lang::set(lang::Lang::En);
        let labels: Vec<String> = context_menu_rows(true, 2, false, false, true)
            .into_iter()
            .map(|(_, l)| l)
            .collect();
        assert_eq!(&labels[..4], ["Copy", "Paste", "Search", "Select All"]);
        assert!(labels.iter().any(|l| l == "New tab with shell"));
        let rows = shell_menu_rows(&[], "cmd.exe");
        assert_eq!(rows[1].1, "Command Prompt · default");
        assert_eq!(broadcast_note(2).as_deref(), Some(" — goes to 3 panes"));
        assert_eq!(keybinds::Action::NextGroup.label(), "Next group");
        // nothing in the shortcuts registry is left in Arabic
        for a in keybinds::Action::ALL {
            assert!(
                !a.label()
                    .chars()
                    .any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)),
                "{} has no English label",
                a.id()
            );
        }
        lang::set(lang::Lang::Ar);
        assert_eq!(keybinds::Action::NextGroup.label(), "المجموعة التالية");
    }

    #[test]
    fn the_menu_opens_left_of_the_pointer_and_stays_inside_the_window() {
        let frame = (1000, 800);
        // room on the left and below: left of the pointer, top at the pointer
        assert_eq!(
            render::menu_origin((600.0, 300.0), (250, 400), frame),
            (350, 300)
        );
        // too close to the left edge: it opens to the right instead
        assert_eq!(
            render::menu_origin((100.0, 300.0), (250, 400), frame),
            (100, 300)
        );
        // too close to the bottom: it opens upward
        assert_eq!(
            render::menu_origin((600.0, 700.0), (250, 400), frame),
            (350, 300)
        );
        // bigger than the window: pinned to the top-left corner
        assert_eq!(
            render::menu_origin((10.0, 10.0), (1200, 900), frame),
            (0, 0)
        );
    }

    #[test]
    fn menu_rows_follow_the_tab() {
        let labels = |rows: Vec<(PaletteRow, String)>| -> Vec<String> {
            rows.into_iter().map(|(_, l)| l).collect()
        };
        let one = labels(context_menu_rows(false, 1, false, false, true));
        assert_eq!(one[0], "لصق", "paste first when nothing is selected");
        assert_eq!(one[2], keybinds::Action::SelectAll.label());
        assert!(
            !one.iter().any(|l| l == "نسخ"),
            "copy stays off the menu until something is selected"
        );
        assert!(
            !one.iter().any(|l| l == keybinds::Action::CopyClean.label()),
            "clean copy stays off the menu until something is selected"
        );
        assert!(
            !one.iter().any(|l| l.contains("تكبير")),
            "no zoom with one pane"
        );
        assert!(one.iter().any(|l| l == "الإعدادات"));
        let sel = labels(context_menu_rows(true, 1, false, false, true));
        assert_eq!(
            &sel[..6],
            [
                "نسخ",
                keybinds::Action::Paste.label(),
                keybinds::Action::Search.label(),
                keybinds::Action::SelectAll.label(),
                "",
                keybinds::Action::CopyClean.label(),
            ]
        );
        let split = labels(context_menu_rows(false, 2, true, true, true));
        assert!(split.iter().any(|l| l == "إلغاء تكبير اللوحة"));
        assert!(split.iter().any(|l| l == "إيقاف الكتابة في كل اللوحات"));
        // every row is a keymap action, so the menu cannot drift from the
        // keys — except the rows that open a list: the menus inside this
        // one, and every command
        let rows = context_menu_rows(true, 3, false, false, true);
        assert!(rows.iter().all(|(r, _)| matches!(
            r,
            PaletteRow::Builtin(_)
                | PaletteRow::Sub(_)
                | PaletteRow::MoreCommands
                | PaletteRow::Separator
        )));
        assert_eq!(
            rows.iter()
                .filter(|(r, _)| matches!(r, PaletteRow::Sub(_)))
                .count(),
            3
        );
    }

    #[test]
    fn the_command_list_has_titles_that_are_never_chosen() {
        lang::set(lang::Lang::En);
        let row = |a| (PaletteRow::Builtin(a), String::new());
        let rows = with_sections(vec![
            row(keybinds::Action::Copy),
            row(keybinds::Action::NewTab),
            (PaletteRow::Shell("cmd".into()), "cmd".into()),
            row(keybinds::Action::ClosePane),
        ]);
        let titles: Vec<_> = (rows.iter().enumerate())
            .filter(|(_, (r, _))| *r == PaletteRow::Separator)
            .map(|(i, (_, title))| (i, title.as_str()))
            .collect();
        assert_eq!(titles, [(0, "Tabs"), (3, "Commands"), (5, "Shell")]);
        // the order inside a part is kept
        assert!(rows[1] == row(keybinds::Action::NewTab));
        assert!(rows[2] == row(keybinds::Action::ClosePane));
        assert_eq!(chosen_row(&rows, 0), 1);
        assert_eq!(chosen_row(&rows, 2), 2);
        assert_eq!(chosen_row(&rows, MENU_NO_SEL), MENU_NO_SEL);
        lang::set(lang::Lang::Ar);
    }

    #[test]
    fn the_palette_finds_a_command_by_its_shown_english_or_arabic_name() {
        lang::set(lang::Lang::Ar);
        let settings = PaletteRow::Builtin(keybinds::Action::Settings);
        let shown = keybinds::Action::Settings.label();
        for q in ["settings", "الإعدادات"] {
            assert!(palette_row_matches(&settings, shown, q), "{q}");
        }
        // any other language finds its own names, and English still works
        lang::set(lang::Lang::from_tag("ru").unwrap());
        let russian = keybinds::Action::Settings.label();
        for q in ["settings", "الإعدادات", "настройки"] {
            assert!(palette_row_matches(&settings, russian, q), "{q}");
        }
        lang::set(lang::Lang::Ar);
        assert!(!palette_row_matches(&settings, shown, "telnet"));
        let telnet = list_row_label(&PaletteRow::OpenTelnet, lang::Lang::Ar).unwrap();
        assert!(palette_row_matches(
            &PaletteRow::OpenTelnet,
            telnet,
            "connect"
        ));
        // a user's own text only ever matches as written
        let snippet = PaletteRow::CopyText("x".into());
        assert!(!palette_row_matches(&snippet, "x", "settings"));
        for row in LIST_ROWS {
            for lang in lang::Lang::ALL {
                assert!(list_row_label(&row, lang).is_some_and(|l| !l.is_empty()));
            }
        }
    }

    #[test]
    fn the_language_list_is_found_by_any_of_its_names() {
        lang::set(lang::Lang::Ar);
        let all = language_choices("");
        assert_eq!(all.len(), lang::Lang::ALL.len() + 1);
        assert_eq!(all[0], (None, "النظام (العربية)".to_string()));
        for query in ["日本", "japanese", " JA "] {
            let found = language_choices(query);
            assert!(
                found.iter().any(|(l, n)| l.is_some() && n == "日本語"),
                "{query}"
            );
        }
        // both Chinese scripts, told apart by name
        assert_eq!(language_choices("chinese").len(), 2);
        assert!(language_choices("zzz").is_empty());
    }

    #[test]
    fn the_welcome_line_shows_once_and_only_to_a_person() {
        assert!(shows_welcome(false, false, false, false));
        assert!(!shows_welcome(true, false, false, false), "used before");
        assert!(!shows_welcome(false, true, false, false), "elevated");
        assert!(
            !shows_welcome(false, false, true, false),
            "a command was asked for"
        );
        assert!(!shows_welcome(false, false, false, true), "a measured run");
    }

    #[test]
    fn the_shell_menu_lists_every_detected_shell_and_marks_the_default() {
        let detected = vec![
            shells::Shell {
                name: "PowerShell".into(),
                command: "powershell.exe".into(),
                ..shells::Shell::default()
            },
            shells::Shell {
                name: "Command Prompt".into(),
                command: "cmd.exe".into(),
                ..shells::Shell::default()
            },
            shells::Shell {
                name: "Git Bash".into(),
                command: r"C:\PROGRA~1\Git\bin\bash.exe --login -i".into(),
                ..shells::Shell::default()
            },
            shells::Shell {
                name: "WSL · Ubuntu".into(),
                command: "wsl.exe -d Ubuntu".into(),
                ..shells::Shell::default()
            },
        ];
        let rows = shell_menu_rows(&detected, "cmd.exe");
        assert_eq!(rows.len(), 5);
        assert!(rows[2].0 == PaletteRow::Shell(detected[2].command.clone()));
        assert_eq!(rows[1].1, "Command Prompt · الافتراضية");
        assert_eq!(rows[3].1, "WSL · Ubuntu");
        // detection has not reported yet: PowerShell and cmd stand in
        let early = shell_menu_rows(&[], "powershell.exe");
        assert_eq!(early.len(), 3);
        assert!(early[2].0 == PaletteRow::OpenSsh);
        assert!(early[1].0 == PaletteRow::Shell("cmd.exe".into()));
        assert_eq!(early[0].1, "PowerShell · الافتراضية");
    }

    #[test]
    fn the_snippet_menu_lists_saved_snippets_and_filters() {
        let cfg = config::UserConfig {
            snippets: vec![
                config::SnippetConfig {
                    name: "grep errors".into(),
                    text: "grep -i error log.txt".into(),
                },
                config::SnippetConfig {
                    name: String::new(),
                    text: "ls -la".into(),
                },
            ],
            ..Default::default()
        };
        let mut app = App::new(test_proxy(), cfg, None, None);
        app.open_snippets_menu();
        let p = app.palette.as_ref().expect("the snippet menu opens");
        assert_eq!(p.mode, PaletteMode::Snippets);
        assert_eq!(p.extras.len(), 2);
        assert!(p.extras[0].0 == PaletteRow::Snippet("grep -i error log.txt".into()));
        assert_eq!(p.extras[0].1, "grep errors");
        // an empty name falls back to the text itself
        assert_eq!(p.extras[1].1, "ls -la");
        // the rows surface through the palette filter
        let rows = app.palette_rows("");
        assert_eq!(rows.len(), 2);
        let hit = app.palette_rows("grep");
        assert_eq!(hit.len(), 1);
        assert!(hit[0].0 == PaletteRow::Snippet("grep -i error log.txt".into()));
    }

    #[test]
    fn the_identity_menu_offers_the_default_then_each_key() {
        let items = vec![
            ssh::IdentityItem {
                path: std::path::PathBuf::from(r"C:\Users\A\.ssh\id_ed25519"),
                name: "id_ed25519".into(),
            },
            ssh::IdentityItem {
                path: std::path::PathBuf::from(r"C:\Users\A\.ssh\id_rsa"),
                name: "id_rsa".into(),
            },
        ];
        let current = ssh::IdentityChoice::File(items[1].path.clone());
        let rows = identity_menu_rows(items.clone(), &current);
        assert_eq!(rows.len(), 3);
        assert!(rows[0].0 == PaletteRow::SshIdentity(ssh::IdentityChoice::Default));
        assert!(
            rows[1].0 == PaletteRow::SshIdentity(ssh::IdentityChoice::File(items[0].path.clone()))
        );
        assert!(
            rows[2].0 == PaletteRow::SshIdentity(ssh::IdentityChoice::File(items[1].path.clone()))
        );
        assert!(rows[1].1.starts_with("id_ed25519"));
        assert!(rows[2].1.starts_with("id_rsa"));
        assert!(rows[2].1.contains(tr("الحالية", "current")));
        assert!(!rows[1].1.contains(tr("الحالية", "current")));
    }

    #[test]
    fn an_empty_identity_menu_still_offers_the_default_and_explains_why() {
        let rows = identity_menu_rows(Vec::new(), &ssh::IdentityChoice::Default);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].0 == PaletteRow::SshIdentity(ssh::IdentityChoice::Default));
        assert!(rows[0].1.contains(tr("الحالية", "current")));
        assert!(rows[0]
            .1
            .contains(tr("لا أزواج مفاتيح في ~/.ssh", "no key pairs in ~/.ssh")));
    }

    #[test]
    fn the_identity_label_names_the_chosen_key() {
        assert_eq!(
            ssh_identity_label(&ssh::IdentityChoice::Default),
            tr("هوية SSH…", "SSH identity…")
        );
        let path = std::path::PathBuf::from(r"C:\Users\A\.ssh\id_ed25519");
        assert_eq!(
            ssh_identity_label(&ssh::IdentityChoice::File(path)),
            format!("{} — id_ed25519", tr("هوية SSH", "SSH identity"))
        );
    }

    #[test]
    fn a_missing_identity_opens_a_card_before_launching_ssh() {
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        let missing =
            std::env::temp_dir().join(format!("bayan-missing-key-{}", std::process::id()));
        let _ = std::fs::remove_file(&missing);
        app.ssh_identity = ssh::IdentityChoice::File(missing);
        app.open_ssh_host("example.com");
        assert!(app.palette.is_none());
        let card = app.blocked_link.as_ref().expect("the missing-key card");
        assert!(card.shown.contains("bayan-missing-key"));
    }

    #[test]
    fn an_empty_ssh_menu_offers_a_host_and_both_source_files() {
        let rows = ssh_empty_rows();
        assert!(rows[0].0 == PaletteRow::SshNewHost(None));
        assert!(rows[0].1.contains("config.json"));
        assert!(rows
            .iter()
            .any(|(row, _)| *row == PaletteRow::OpenSshConfig));
        assert!(rows
            .iter()
            .any(|(row, _)| *row == PaletteRow::OpenSshHostsConfig));
        let labels: Vec<&str> = rows.iter().map(|(_, label)| label.as_str()).collect();
        assert!(
            labels.iter().any(|label| label.contains("~/.ssh/config")),
            "the SSH config source must be on screen: {labels:?}"
        );
        assert!(
            labels.iter().any(|label| label.contains("ssh_hosts")),
            "the config.json source must be on screen: {labels:?}"
        );
    }

    #[test]
    fn a_saved_host_list_still_offers_adding_another() {
        let hosts = ssh::host_list(&["example.com".into()], "");
        let rows = ssh_host_rows(hosts);
        assert!(rows
            .iter()
            .any(|(row, _)| *row == PaletteRow::SshHost("example.com".into())));
        assert!(
            rows.iter()
                .any(|(row, _)| *row == PaletteRow::SshNewHost(None)),
            "the add-host row must not disappear once a host exists"
        );
    }

    #[test]
    fn the_add_host_palette_only_offers_a_safe_destination() {
        let empty = add_ssh_host_rows("");
        assert!(empty
            .iter()
            .all(|(row, _)| !matches!(row, PaletteRow::SshNewHost(Some(_)))));
        let bad = add_ssh_host_rows("-oProxyCommand=calc");
        assert!(bad
            .iter()
            .all(|(row, _)| !matches!(row, PaletteRow::SshNewHost(Some(_)))));
        let typed = add_ssh_host_rows("  me@example.com ");
        assert!(
            typed[0].0 == PaletteRow::SshNewHost(Some("me@example.com".into())),
            "the typed row must carry the canonical token"
        );
        assert!(typed[0].1.contains("me@example.com"));
        assert_eq!(
            typed_ssh_host("example.com").as_deref(),
            Some("example.com")
        );
        assert_eq!(typed_ssh_host("Host *"), None);
    }

    #[test]
    fn no_snippets_opens_a_card_not_an_empty_menu() {
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        app.open_snippets_menu();
        assert!(app.palette.is_none());
        assert!(app.blocked_link.is_some());
    }

    #[test]
    fn a_saved_name_survives_and_old_files_still_parse() {
        let s = SavedState {
            tabs: vec![SavedTab {
                color: None,
                cwds: vec![None],
                weights: vec![1.0],
                orientation: 0,
                focused: 0,
                layout: None,
                name: Some("سجلات".into()),
                group: 0,
                shells: Vec::new(),
            }],
            active: 0,
            groups: Vec::new(),
            window: None,
            window_id: None,
            others: Vec::new(),
        };
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(
            parse_state(&json).unwrap().tabs[0].name.as_deref(),
            Some("سجلات")
        );
        let old = r#"{"tabs":[{"cwds":[null]}],"active":0}"#;
        assert_eq!(parse_state(old).unwrap().tabs[0].name, None);
    }

    #[test]
    fn an_elevated_rename_or_group_change_does_not_write_session_json() {
        let dir = std::env::temp_dir().join(format!("bayan-session-elev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.json");
        std::fs::write(&path, b"ORIGINAL").unwrap();
        super::SESSION_FILE.with(|slot| *slot.borrow_mut() = Some(path.clone()));
        let mut app = super::session_app(super::test_proxy(), true);
        app.rename_tab(Some("مسؤول".into()));
        app.rename_group(Some("مجموعة".into()));
        app.move_tab_to_group(None);
        app.blocked_link = Some(BlockedLink {
            reason: "load".into(),
            shown: "config.json is unreadable".into(),
            confirm: None,
            is_app_error: true,
        });
        app.apply_admin_notice();
        let both = app
            .blocked_link
            .as_ref()
            .expect("config error and admin notice");
        assert!(both.shown.contains("config.json"));
        assert!(both.shown.contains("الإضافات"));
        app.open_posh();
        SESSION_FILE.with(|slot| *slot.borrow_mut() = None);
        assert_eq!(std::fs::read(&path).unwrap(), b"ORIGINAL");
        assert!(app.posh.is_none());
        let card = app.blocked_link.as_ref().expect("the picker refusal");
        assert!(card.shown.contains("منتقي"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
fn session_app(proxy: EventLoopProxy<UserEvent>, elevated: bool) -> App {
    let mut app = App::new(proxy, config::UserConfig::default(), None, None);
    app.shell_profiles_ready = true;
    app.startup_pending = false;
    app.tabs = vec![Tab {
        panes: Vec::new(),
        layout: layout::Node::single(),
        focused: 0,
        title: "بيان".into(),
        name: None,
        attention: false,
        broadcast: false,
        zoomed: false,
        group: 0,
        profile: None,
        color: None,
    }];
    app.next_id = 1;
    app.size = TermSize { cols: 80, rows: 24 };
    app.elevated = elevated;
    app
}

/// Smooth-scroll resets and pointer hits, through the `App` methods that
/// own them. Deleting the call inside `wakeup`, `relayout_active`,
/// `rebuild_renderer`, `locate`, or `try_report_press` fails one of these.
#[cfg(test)]
mod scroll_app_tests {
    use super::*;
    use std::time::Duration;

    pub(crate) fn bare() -> App {
        let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
        app.startup_pending = false;
        app.next_id = 1;
        app.size = TermSize { cols: 40, rows: 12 };
        app
    }

    /// A paste that needs the confirm card has typed nothing yet, so the
    /// second right-click takes the card down and opens the menu. A card
    /// that no right-click raised stays, like under any other click.
    #[test]
    fn the_second_right_click_swaps_the_paste_card_for_the_menu() {
        let (mut app, id, _written) = host(true);
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w as f64, r.cell_h as f64)
        };
        app.cursor_pos = PhysicalPosition::new(cw * 10.5, ch * 5.5);
        let first = mouse::RightPaste {
            pane: id,
            text: None,
            card: true,
        };
        for (first, menu) in [(None, false), (Some(first), true)] {
            app.arm_pending_paste("one\ntwo".into(), None);
            app.right_paste = first;
            app.right_press(false);
            assert_eq!(app.pending_paste.is_none(), menu);
            assert_eq!(
                app.palette
                    .as_ref()
                    .is_some_and(|p| p.mode.menu_anchor().is_some()),
                menu
            );
        }
    }

    /// cmd, from the bytes it prints to the keys that go back: a command is
    /// remembered at Enter, offered when the next one starts like it, and
    /// sent only when it is taken.
    #[test]
    fn an_earlier_command_is_offered_and_taken() {
        let (mut app, _, written) = host(true);
        app.tabs[0].panes[0].session.set_shell_for_test("cmd.exe");
        let mut row = 0;
        let mut prompt = |app: &mut App, typed: &str| {
            let session = &app.tabs[0].panes[0].session;
            let mut parser: alacritty_terminal::vte::ansi::Processor =
                alacritty_terminal::vte::ansi::Processor::new();
            row += 1;
            let screen = format!("\x1b[{row};1HC:\\>{typed}");
            parser.advance(&mut *session.test_term(), screen.as_bytes());
            session.test_meta().unproven_prompt = Some((row as u64 - 1, 4));
        };
        let look = |app: &mut App| {
            let pane = &mut app.tabs[0].panes[0];
            pane.session.fill_frame(&mut pane.frame, None);
            app.refresh_suggestions();
            app.tabs[0].panes[0].frame.ghost.clone()
        };
        let enter = |app: &App| {
            let session = &app.tabs[0].panes[0].session;
            let term = session.test_term();
            term::capture_command_core(&term, &mut session.test_meta());
        };
        prompt(&mut app, "git status --short");
        assert_eq!(look(&mut app), "", "nothing to go by yet");
        enter(&app);
        prompt(&mut app, "set TOKEN=1");
        enter(&app);
        prompt(&mut app, "git");
        assert_eq!(look(&mut app), " status --short");
        assert!(app.take_suggestion(false));
        assert_eq!(written.wait(), b" status");
        assert!(!app.take_suggestion(true), "one press, one answer");
        look(&mut app);
        assert!(app.take_suggestion(true));
        assert_eq!(written.wait(), b" status --short");

        assert!(app.open_command_history());
        let rows = app.palette_rows("");
        assert_eq!(rows.len(), 1, "the token is not in the list");
        app.palette = None;
        app.recall_command("git status --short");
        assert_eq!(written.wait(), b"\x7f\x7f\x7fgit status --short");

        app.config.command_suggestions = Some(false);
        assert_eq!(look(&mut app), "");
        assert!(!app.open_command_history());
        app.config.command_suggestions = None;
        app.elevated = true;
        assert_eq!(look(&mut app), "");
    }

    /// A tab pressed on the bar and let go at the edge of a pane of the tab
    /// that was on screen: one tab is left, with both programs side by side.
    #[test]
    fn a_tab_let_go_at_a_panes_edge_joins_the_other_tab() {
        let start = || {
            let (mut app, first, _) = host(true);
            let (mut other, _, written) = host(false);
            let mut tab = other.tabs.remove(0);
            tab.panes[0].id = 7;
            app.tabs.push(tab);
            app.mru.touch(1);
            app.mru.touch(0);
            let under = app.tab_under_drag(1);
            assert_eq!(under, Some(0));
            app.switch_tab(1);
            app.tab_drag = Some(TabDrag {
                tab: 1,
                start: PhysicalPosition::new(4.0, -10.0),
                target: 1,
                engaged: false,
                under,
                dock: None,
            });
            (app, first, written)
        };
        let ids = |app: &App, ti: usize| -> Vec<u64> {
            app.tabs[ti].panes.iter().map(|p| p.id).collect()
        };
        let (mut app, first, written) = start();
        let (_, _, w, h) = app.content_rect().unwrap();
        let at = |x: f64, y: f64| PhysicalPosition::new(w as f64 * x, h as f64 * y);
        app.cursor_moved(at(0.9, 0.5));
        assert_eq!(app.active, 0, "the tab under the drag is on screen");
        let outline = |app: &App| app.renderer.as_ref().unwrap().pane_swap_rect;
        let shown = outline(&app);
        // past the outer edge is still that edge
        app.cursor_moved(at(1.2, 0.5));
        assert_eq!(outline(&app), shown);
        let drag = app.tab_drag.take().unwrap();
        assert!(app.dock_tab(drag.tab, drag.under.unwrap(), drag.dock.unwrap()));
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(ids(&app, 0), [first, 7]);
        assert_eq!((app.active, app.tabs[0].focused), (0, 1));
        let rects = app.pane_rects();
        assert!(rects[0].0 < rects[1].0, "{rects:?}");
        assert_eq!(shown, Some(rects[1]), "it lands where the outline was");
        assert!(app.renderer.as_ref().unwrap().pane_swap_rect.is_none());
        app.tabs[0].panes[1].session.write(b"still here");
        assert_eq!(written.wait(), b"still here");

        // the middle docks nowhere, and the bar brings the tab back
        let (mut app, ..) = start();
        app.cursor_moved(at(0.5, 0.5));
        assert_eq!(app.tab_drag.unwrap().dock, None);
        app.cursor_moved(PhysicalPosition::new(4.0, -10.0));
        assert_eq!(app.active, 1);
        assert!(app.tab_drag.unwrap().engaged);
        assert_eq!(app.tabs.len(), 2);

        // a click that slips a little below the bar is still a click
        let (mut app, ..) = start();
        app.cursor_moved(PhysicalPosition::new(4.0, 2.0));
        assert_eq!(app.active, 1);
        assert!(!app.tab_drag.unwrap().engaged);

        // a drag cut short, by the keyboard too, leaves the pressed tab
        for cut in [App::abandon_mouse, |app: &mut App| {
            app.move_active_tab(true)
        }] {
            let (mut app, ..) = start();
            app.cursor_moved(at(0.9, 0.5));
            let pressed = app.tabs[1].panes[0].id;
            cut(&mut app);
            assert!(app.tab_drag.is_none());
            assert_eq!(app.tabs[app.active].panes[0].id, pressed);
        }

        // a zoomed pane hides the place a tab would take
        let (mut app, ..) = start();
        app.tabs[0].zoomed = true;
        app.cursor_moved(at(0.9, 0.5));
        assert_eq!(app.tab_drag.unwrap().dock, None);
        assert_eq!(outline(&app), None);
    }

    /// cmd, from the bytes of its prompt: Tab writes, lists, or stays cmd's,
    /// and only at a prompt that reported its folder.
    #[test]
    fn tab_completes_a_command_at_cmds_own_prompt() {
        let (mut app, _, written) = host(true);
        app.tabs[0].panes[0].session.set_shell_for_test("cmd.exe");
        let mut row = 0;
        let mut prompt = |app: &mut App, typed: &str, folder: Option<&str>| {
            let session = &app.tabs[0].panes[0].session;
            let mut parser: alacritty_terminal::vte::ansi::Processor =
                alacritty_terminal::vte::ansi::Processor::new();
            row += 1;
            let screen = format!("\x1b[{row};1HC:\\>{typed}");
            parser.advance(&mut *session.test_term(), screen.as_bytes());
            let mut meta = session.test_meta();
            meta.unproven_prompt = Some((row as u64 - 1, 4));
            meta.prompt_cwd = folder.map(|f| (row as u64, f.to_string()));
            drop(meta);
            let long_ago = Instant::now() - NO_ECHO;
            app.tabs[0].panes[0].session.wrote_at = long_ago;
        };
        let here = Some("C:\\");
        prompt(&mut app, "git swi", here);
        assert!(app.complete_command());
        assert_eq!(written.wait(), b"tch ");

        prompt(&mut app, "git sta", here);
        assert!(app.complete_command());
        let rows = app.palette_rows("");
        assert_eq!(rows.len(), 2);
        assert!(rows[1].0 == PaletteRow::Recall("git status ".into()));
        assert_eq!(rows[1].1, "status");
        app.palette = None;

        prompt(&mut app, "git switch f", here);
        let answer = |typed: &str, names: &[&str]| git_refs::Reply::Names {
            pane: app.tabs[0].panes[0].id,
            typed: typed.into(),
            names: names.iter().map(|n| n.to_string()).collect(),
        };
        let late = answer("git switch ", &["main"]);
        let found = answer("git switch f", &["fix/one", "main"]);
        let again = answer("git switch f", &["fix/one", "main"]);
        let none = answer("git switch f", &["main"]);
        assert!(app.complete_command());
        app.git_answered(late);
        assert!(app.complete_command(), "a second Tab waits with the first");
        app.git_answered(found);
        assert_eq!(written.wait(), b"ix/one ", "the late answer wrote nothing");
        app.git_answered(again);
        prompt(&mut app, "git switch f", here);
        assert!(app.complete_command());
        app.git_answered(none);
        assert_eq!(written.wait(), b"\t", "the second answer wrote nothing");

        // keys on their way: the line on screen is an old one
        prompt(&mut app, "git sw", here);
        let sent = Instant::now();
        app.tabs[0].panes[0].session.wrote_at = sent;
        assert!(app.complete_command());
        assert_eq!(app.step_tab(sent), Some(sent + NO_ECHO));
        app.tabs[0].panes[0].last_output = Some(sent + ECHO / 2);
        assert_eq!(app.step_tab(sent + ECHO / 2), Some(sent + ECHO));
        prompt(&mut app, "git swi", here);
        app.tabs[0].panes[0].session.wrote_at = sent;
        assert_eq!(app.step_tab(sent + ECHO), None);
        assert_eq!(written.wait(), b"tch ");

        // a key right after a Tab that waits: cmd gets both, in order
        prompt(&mut app, "cd Doc", here);
        app.tabs[0].panes[0].session.wrote_at = Instant::now();
        assert!(app.complete_command());
        app.send_held_tab();
        assert_eq!(written.wait(), b"\t");
        assert!(app.tab_wait.is_none());
        app.send_held_tab(); // and only once

        let names: Vec<String> = (0..MAX_NAMES + 5).map(|n| format!("v{n}")).collect();
        let list = complete::step("v", names.iter().map(String::as_str));
        assert!(app.complete_with("git checkout v", list));
        let rows = app.palette_rows("");
        assert_eq!(rows.len(), MAX_NAMES + 1);
        assert_eq!(rows[MAX_NAMES].1, "… +5");
        app.palette = None;

        prompt(&mut app, "cd pro", here);
        assert!(!app.complete_command());
        prompt(&mut app, "git swi", None);
        assert!(!app.complete_command(), "an ssh's prompt is not cmd's");
        prompt(&mut app, "git swi", here);
        app.config.tab_completion = Some(false);
        assert!(!app.complete_command());
        app.config.tab_completion = None;
        app.elevated = true;
        assert!(!app.complete_command());
    }

    #[test]
    fn the_palette_saves_and_removes_an_alias() {
        let mut list = aliases::Aliases::new();
        let set = |n: &str, v: &str| PaletteRow::SetAlias(n.into(), v.into());
        assert!(alias_rows(&list, "git").is_empty());
        let rows = alias_rows(&list, "alias gs=git status");
        assert!(rows[0].0 == set("gs", "git status"));
        assert!(
            alias_rows(&list, "alias gs=").is_empty(),
            "nothing to remove"
        );
        list.insert("gs".into(), "git status".into());
        assert!(alias_rows(&list, "alias gs=")[0].0 == set("gs", ""));
        assert_eq!(alias_rows(&list, "alias")[0].1, "alias gs=git status");
    }

    /// Right-click on a marked word, pick a suggestion: the caret walks to
    /// the word, the letters go, the new ones come, and it walks back.
    #[test]
    fn a_suggestion_replaces_the_word_that_was_clicked() {
        lang::set(lang::Lang::En);
        let (mut app, id, written) = host(true);
        let show = |app: &App, text: &str, col: usize| {
            let mut parser: alacritty_terminal::vte::ansi::Processor =
                alacritty_terminal::vte::ansi::Processor::new();
            let rule = "─".repeat(40);
            let screen = format!("\x1b[H❯\u{a0}{text}\r\n{rule}\x1b[1;{}H", col + 1);
            let session = &app.tabs[0].panes[0].session;
            parser.advance(&mut *session.test_term(), screen.as_bytes());
            session.test_meta().running_cmd = "claude".into();
        };
        show(&app, "fix teh bug", 13);
        let pane = &mut app.tabs[0].panes[0];
        pane.session.fill_frame(&mut pane.frame, None);
        let (jobs, _asked) = std::sync::mpsc::channel();
        app.speller.marks(&pane.frame, || jobs);
        app.speller.answered("teh".into(), Some(vec!["the".into()]));
        pane.frame.spell = app.speller.marks(&pane.frame, || unreachable!());

        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w as f64, r.cell_h as f64)
        };
        app.menu_word = app.misspelled_at(PhysicalPosition::new(cw * 2.5, ch * 0.5));
        assert!(app.menu_word.is_none(), "`fix` is right");
        app.menu_word = app.misspelled_at(PhysicalPosition::new(cw * 7.5, ch * 0.5));
        let rows = app.context_rows();
        assert!(rows[0] == (PaletteRow::SpellFix("the".into()), "the".into()));
        assert_eq!(rows[1].1, "Add to dictionary");

        let (pane, word) = app.menu_word.take().unwrap();
        assert_eq!(pane, id);
        let t0 = Instant::now();
        app.spell_fix = Some(spell::Fix::new(pane, word, "the".into(), t0));
        let expect = |app: &mut App, keys: &[u8]| {
            let due = app.spell_fix.as_ref().unwrap().due();
            app.step_spell_fix(due);
            assert_eq!(written.wait(), keys);
        };
        expect(&mut app, &b"\x1b[D".repeat(4));
        show(&app, "fix teh bug", 9);
        expect(&mut app, b"\x7f\x7f\x7f");
        expect(&mut app, b"the");
        expect(&mut app, &b"\x1b[C".repeat(4));
        assert!(app.spell_fix.is_none());
    }

    /// The process is most of a blink period old when the first prompt can be
    /// drawn. Its cursor has to start "on", not wherever the clock got to.
    #[test]
    fn the_first_output_shows_the_cursor_at_once() {
        let mut app = bare();
        app.focused = true;
        app.last_input = Instant::now()
            .checked_sub(Duration::from_millis(BLINK_MS as u64 + 200))
            .unwrap();
        assert!(!app.cursor_blink_state().0, "the off half, before the fix");
        app.wakeup(0);
        assert!(app.cursor_blink_state().0);
        // later output does not hold the cursor on
        app.last_input = Instant::now()
            .checked_sub(Duration::from_millis(BLINK_MS as u64 + 200))
            .unwrap();
        app.wakeup(0);
        assert!(!app.cursor_blink_state().0);
    }

    fn host(draw: bool) -> (App, u64, term::HeadlessWrite) {
        let mut app = bare();
        if draw {
            app.renderer = Some(render::Renderer::new(1.0, &app.config, 0.0));
        }
        let (cw, ch) = app
            .renderer
            .as_ref()
            .map(|r| (r.cell_w, r.cell_h))
            .unwrap_or((8.0, 16.0));
        let cols = 40usize;
        let rows = 12usize;
        app.test_content = Some((
            0,
            0,
            (cw * cols as f32).ceil() as i32,
            (ch * rows as f32).ceil() as i32,
        ));
        let (session, written) =
            term::Session::headless(TermSize { cols, rows }, app.proxy.clone(), 0);
        app.tabs.push(Tab {
            panes: vec![Pane {
                id: 0,
                session,
                frame: pane_frame::PaneFrame::new(),
                visual_selection: None,
                command: String::new(),
                profile: None,
                last_output: None,
                progress: None,
                status: None,
                issues: Vec::new(),
                pass_lock: false,
                awake: awake::Wish::Nothing,
                ended: None,
                born: Instant::now(),
                mux: None,
            }],
            layout: layout::Node::single(),
            focused: 0,
            title: "t".into(),
            name: None,
            attention: false,
            broadcast: false,
            zoomed: false,
            group: 0,
            profile: None,
            color: None,
        });
        (app, 0, written)
    }

    fn feed(app: &App, bytes: &[u8]) {
        let mut t = app.tabs[0].panes[0].session.test_term();
        let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
        parser.advance(&mut *t, bytes);
    }

    fn display_offset(app: &App) -> usize {
        app.tabs[0].panes[0].session.scroll_facts().offset as usize
    }

    /// The real wheel-during-drag path: a held local selection, a wheel
    /// scroll, and `reextend_selection_after_scroll` must keep the anchor
    /// fixed and move the endpoint onto the pointer's cell in the NEW
    /// viewport (here, a history line). Drives the actual App hook with a
    /// renderer and pane geometry, not just the session primitives.
    #[test]
    fn wheel_scroll_during_a_held_drag_extends_the_selection_into_history() {
        use alacritty_terminal::index::{Line, Side};
        use alacritty_terminal::selection::SelectionType;
        let (mut app, id, _) = host(true);
        for i in 0..40 {
            feed(&app, format!("line {i}\r\n").as_bytes());
        }
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w, r.cell_h)
        };
        // press at viewport row 5, column 3: a local Simple drag
        let anchor =
            app.tabs[0].panes[0]
                .session
                .start_selection(SelectionType::Simple, 5, 3, Side::Left);
        app.mouse.selecting = true;
        app.sel_pane = Some(id);
        app.drag_anchor = Some((anchor, Side::Left));
        app.tabs[0].panes[0]
            .session
            .extend_selection_drag(5, 6, Side::Left, None);
        // wheel up three lines while the button is held
        app.tabs[0].panes[0].session.scroll_display_by(3);
        assert_eq!(display_offset(&app), 3);
        // the pointer now rests on viewport row 2 of the scrolled view
        app.cursor_pos = PhysicalPosition::new((cw / 2.0) as f64, (2.0 * ch + ch / 2.0) as f64);
        app.reextend_selection_after_scroll(id);
        let sel = app.tabs[0].panes[0]
            .session
            .selection()
            .expect("the selection survives the wheel scroll");
        let t = app.tabs[0].panes[0].session.test_term();
        let range = sel.to_range(&t).expect("a multi-line range");
        assert_eq!(
            range.start.line,
            Line(-1),
            "the endpoint reached into history"
        );
        assert_eq!(range.end.line, Line(5), "the anchor stayed fixed");
    }

    #[test]
    fn a_drag_into_the_padding_takes_the_whole_right_to_left_line() {
        use alacritty_terminal::selection::SelectionType;
        for text in ["שלום עולם", "مرحبا بالعالم"] {
            let (mut app, id, _) = host(true);
            feed(&app, text.as_bytes());
            selection_quads(&mut app); // lays the row out
            let rect = app.pane_rects()[0];
            let y = f64::from(rect.1) + 3.0;
            let left = PhysicalPosition::new(f64::from(rect.0) + 1.0, y);
            let (_, row, col, side) = app.pane_cell_at(left).unwrap();
            let anchor =
                app.tabs[0].panes[0]
                    .session
                    .start_selection(SelectionType::Simple, row, col, side);
            app.mouse.selecting = true;
            app.sel_pane = Some(id);
            app.drag_anchor = Some((anchor, side));
            app.extend_selection(PhysicalPosition::new(f64::from(rect.0 + rect.2) + 5.0, y));
            let pane = &app.tabs[0].panes[0];
            let native = pane.session.selection().expect(text);
            let t = pane.session.test_term();
            let range = native.to_range(&t).expect(text);
            assert_eq!(range.start.column.0, 0, "{text}");
            assert!(range.end.column.0 + 1 >= text.chars().count(), "{text}");
        }
    }

    /// Draw one frame the way `redraw` does (fill_frame -> begin_frame ->
    /// draw_pane_with_selection) and report the selection-coloured vertex
    /// count, whether a visual snapshot validated, and whether the frame
    /// carried a native range. Diagnostic for the drag/wheel flicker.
    fn selection_quads(app: &mut App) -> (usize, bool, bool) {
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w, r.cell_h)
        };
        let rect = app.pane_rects()[0];
        let sub = app.smooth.get(&0).map(|s| s.subline).unwrap_or(0.0);
        let scroll_px = scroll::offset_px(sub, ch);
        let pane = &mut app.tabs[0].panes[0];
        pane.session.fill_frame(
            &mut pane.frame,
            Some((cw.round().max(1.0) as u32, ch.round().max(1.0) as u32)),
        );
        let rows = pane.frame.rows;
        let has_range = pane.frame.selection_range.is_some();
        let line_dir = vec![bidi_ctl::ParagraphDir::Default; rows];
        let view = render::PaneView {
            rect,
            focused: true,
            cursor: config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            bidi_mode: bidi_ctl::BidiReorder::Full,
            line_dir: &line_dir,
            search_match: None,
            search_all: &[],
            marks: &pane.frame.marks,
            link_hover: None,
            link_tip: None,
            scroll_px,
            peek_dir: bidi_ctl::ParagraphDir::Default,
        };
        let visual = pane.visual_selection(pane.frame.selection.as_ref());
        let has_visual = visual.is_some();
        let r = app.renderer.as_mut().unwrap();
        r.begin_frame();
        let mut out = Vec::new();
        r.draw_pane_with_selection(&mut out, &view, &pane.frame, visual);
        let want = [80.0 / 255.0, 140.0 / 255.0, 1.0, 90.0 / 255.0];
        (
            out.iter().filter(|v| v.color == want).count(),
            has_visual,
            has_range,
        )
    }

    #[test]
    fn drag_and_wheel_frames_keep_selection_quads() {
        use alacritty_terminal::index::Side;
        use alacritty_terminal::selection::SelectionType;
        let (mut app, id, _) = host(true);
        for i in 0..40 {
            feed(&app, format!("line {i}\r\n").as_bytes());
        }
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w, r.cell_h)
        };
        let pos = |row: f64, col: f64| {
            PhysicalPosition::new(
                col * cw as f64 + cw as f64 / 2.0,
                row * ch as f64 + ch as f64 / 2.0,
            )
        };
        // press at viewport row 5, column 3: a local Simple drag
        app.cursor_pos = pos(5.0, 3.0);
        let anchor =
            app.tabs[0].panes[0]
                .session
                .start_selection(SelectionType::Simple, 5, 3, Side::Left);
        app.mouse.selecting = true;
        app.sel_pane = Some(id);
        app.drag_anchor = Some((anchor, Side::Left));
        let q0 = selection_quads(&mut app);
        // plain drag, no wheel: two moves, a frame each
        app.cursor_pos = pos(7.0, 10.0);
        app.cursor_moved(app.cursor_pos);
        let q1 = selection_quads(&mut app);
        app.cursor_pos = pos(8.0, 2.0);
        app.cursor_moved(app.cursor_pos);
        let q2 = selection_quads(&mut app);
        eprintln!("plain drag (quads, visual, range): {q0:?} {q1:?} {q2:?}");
        assert!(q1.0 > 0 && q2.0 > 0, "plain drag must draw selection");
        // wheel up three lines while the button is held (smooth default on)
        app.mouse_wheel(winit::event::MouseScrollDelta::LineDelta(0.0, 3.0));
        let mut frames = vec![selection_quads(&mut app)];
        for _ in 0..100 {
            if app.tick_smooth_scroll().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(9));
            frames.push(selection_quads(&mut app));
        }
        eprintln!("wheel frames: {frames:?} offset={}", display_offset(&app));
        // the pointer moves again after the scroll settled
        app.cursor_pos = pos(4.0, 6.0);
        app.cursor_moved(app.cursor_pos);
        let q3 = selection_quads(&mut app);
        eprintln!("post-wheel move: {q3:?}");
        assert!(
            frames.iter().all(|f| f.0 > 0),
            "wheel frames lost the selection: {frames:?}"
        );
        assert_no_collapse_and_regrow(&frames);
        assert!(q3.0 > 0, "post-wheel drag lost the selection");
        // the anchor stayed fixed in history; the endpoint reached the
        // pointer's content line at the settled offset
        let sel = app.tabs[0].panes[0]
            .session
            .selection()
            .expect("the selection survives the wheel");
        let t = app.tabs[0].panes[0].session.test_term();
        let range = sel.to_range(&t).expect("a multi-line range");
        assert_eq!(range.end.line, alacritty_terminal::index::Line(5));
        assert!(range.start.line < alacritty_terminal::index::Line(0));
    }

    /// The kept command line, from Enter at cmd's prompt to a click on it.
    #[test]
    fn a_click_on_the_kept_command_goes_back_to_it() {
        let (mut app, _, _) = host(true);
        let prompt = br"C:\src>";
        feed(&app, prompt);
        feed(&app, b"cargo build");
        {
            let session = &app.tabs[0].panes[0].session;
            let term = session.test_term();
            // where cmd's own mark says input begins
            session.test_meta().unproven_prompt = Some((0, prompt.len()));
            term::capture_command_core(&term, &mut session.test_meta());
        }
        feed(&app, b"\r\n");
        for i in 0..60 {
            feed(
                &app,
                format!("   Compiling crate-{i} v1.0.{i}\r\n").as_bytes(),
            );
        }
        feed(&app, prompt);
        let first_row = PhysicalPosition::new(30.0, 4.0);
        let _ = selection_quads(&mut app);
        assert_eq!(app.sticky_at(first_row), None, "the live screen is whole");

        app.tabs[0].panes[0].session.scroll_display_by(20);
        let _ = selection_quads(&mut app);
        let kept = app.sticky_at(first_row);
        assert_eq!(kept, Some((0, 0)));
        assert_eq!(app.sticky_at(PhysicalPosition::new(30.0, 60.0)), None);
        app.mouse.selecting = true;
        assert_eq!(app.sticky_at(first_row), None, "a drag needs every row");
        app.mouse.selecting = false;
        app.config.sticky_command = Some(false);
        assert_eq!(app.sticky_at(first_row), None);
        app.config.sticky_command = None;

        app.back_to_command(0, 0);
        let _ = selection_quads(&mut app);
        assert_eq!(app.sticky_at(first_row), None, "the command is in view");
        let session = &app.tabs[0].panes[0].session;
        let term = session.test_term();
        assert_eq!(term.grid().display_offset(), term.grid().history_size());
    }

    #[test]
    fn hints_label_links_first_and_everything_worth_copying() {
        let (mut app, _, _) = host(true);
        feed(
            &app,
            b"2a2d6a6 fix src/pick.rs\r\nsee https://a.example/x\r\n",
        );
        app.arm_hints();
        let hints = app.hints.as_ref().expect("armed");
        let seen: Vec<_> = hints
            .chips
            .iter()
            .map(|c| {
                (
                    c.label.as_str(),
                    c.pick.text.as_str(),
                    c.pick.link.is_some(),
                )
            })
            .collect();
        assert_eq!(seen[0], ("a", "https://a.example/x", true));
        assert!(seen.contains(&("b", "2a2d6a6", false)), "{seen:?}");
        assert!(seen.iter().any(|(_, text, _)| *text == "src/pick.rs"));
    }

    /// The flicker signature: the highlight blinks to near-nothing mid-ease
    /// and then grows back. Once a frame drops below 50 quads, no later frame
    /// may exceed 100 — the selection may shrink once to its final shape,
    /// but it must not collapse and regrow.
    fn assert_no_collapse_and_regrow(frames: &[(usize, bool, bool)]) {
        let mut dipped = false;
        for &(q, _, _) in frames {
            if q < 50 {
                dipped = true;
            } else if dipped {
                assert!(
                    q <= 100,
                    "selection collapsed and regrew (flicker): {frames:?}"
                );
            }
        }
    }

    /// One notch with the pointer below the anchor: the selection takes its
    /// final shape in a single discrete step and stays stable through the
    /// ease — no animated collapse through the anchor line.
    #[test]
    fn one_notch_below_the_anchor_does_not_animate_a_collapse() {
        use alacritty_terminal::index::Side;
        use alacritty_terminal::selection::SelectionType;
        let (mut app, id, _) = host(true);
        for i in 0..40 {
            feed(&app, format!("line {i}\r\n").as_bytes());
        }
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w, r.cell_h)
        };
        let pos = |row: f64, col: f64| {
            PhysicalPosition::new(
                col * cw as f64 + cw as f64 / 2.0,
                row * ch as f64 + ch as f64 / 2.0,
            )
        };
        app.cursor_pos = pos(5.0, 3.0);
        let anchor =
            app.tabs[0].panes[0]
                .session
                .start_selection(SelectionType::Simple, 5, 3, Side::Left);
        app.mouse.selecting = true;
        app.sel_pane = Some(id);
        app.drag_anchor = Some((anchor, Side::Left));
        selection_quads(&mut app);
        app.cursor_pos = pos(8.0, 2.0);
        app.cursor_moved(app.cursor_pos);
        let before = selection_quads(&mut app);
        assert!(before.0 > 100);
        // one notch = three lines: the settle offset carries the pointer's
        // content line onto the anchor's line
        app.mouse_wheel(winit::event::MouseScrollDelta::LineDelta(0.0, 1.0));
        let mut frames = vec![selection_quads(&mut app)];
        for _ in 0..100 {
            if app.tick_smooth_scroll().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(9));
            frames.push(selection_quads(&mut app));
        }
        eprintln!("one-notch frames: {frames:?}");
        assert_no_collapse_and_regrow(&frames);
        let sel = app.tabs[0].panes[0]
            .session
            .selection()
            .expect("the selection survives");
        let t = app.tabs[0].panes[0].session.test_term();
        let range = sel.to_range(&t).expect("a range");
        assert_eq!(
            range.end.line,
            alacritty_terminal::index::Line(5),
            "the anchor stayed fixed"
        );
    }

    /// The last ticks of a notch, frozen: the viewport already shows the line
    /// below the target, and rounding leaves the sum a hair under three. The
    /// endpoint stays on the settle line instead of the line under the
    /// pointer in this one frame.
    #[test]
    fn the_end_of_a_notch_keeps_the_endpoint_on_the_settle_line() {
        use alacritty_terminal::index::{Line, Side};
        use alacritty_terminal::selection::SelectionType;
        for (subline, pending) in [(0.25, 0.75), (0.25, 0.749_999_8), (0.25, 1.0)] {
            let (mut app, id, _) = host(true);
            for i in 0..40 {
                feed(&app, format!("line {i}\r\n").as_bytes());
            }
            let (cw, ch) = {
                let r = app.renderer.as_ref().unwrap();
                (r.cell_w as f64, r.cell_h as f64)
            };
            let anchor = app.tabs[0].panes[0].session.start_selection(
                SelectionType::Simple,
                5,
                3,
                Side::Left,
            );
            app.mouse.selecting = true;
            app.sel_pane = Some(id);
            app.drag_anchor = Some((anchor, Side::Left));
            app.tabs[0].panes[0].session.scroll_display_by(2);
            let mut state = scroll::PaneScroll::with_subline(subline);
            state.pending = pending;
            app.smooth.insert(id, state);
            // Low in row 8: this frame's hit is line 6, the settled one 5.
            app.cursor_pos = PhysicalPosition::new(6.5 * cw, 8.5 * ch);
            app.reextend_selection_after_scroll(id);
            let sel = app.tabs[0].panes[0].session.selection().unwrap();
            let t = app.tabs[0].panes[0].session.test_term();
            let range = sel.to_range(&t).expect("a range");
            assert_eq!(
                (range.start.line, range.end.line),
                (Line(5), Line(5)),
                "subline {subline}, pending {pending}"
            );
        }
    }

    /// Decisive experiment: wheel scroll WITHOUT reextend (the pre-M41
    /// content-anchored behavior) vs WITH it. Draws a frame after each step.
    #[test]
    fn wheel_without_reextend_keeps_the_content_anchored_selection() {
        use alacritty_terminal::index::Side;
        use alacritty_terminal::selection::SelectionType;
        let (mut app, id, _) = host(true);
        for i in 0..40 {
            feed(&app, format!("line {i}\r\n").as_bytes());
        }
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w, r.cell_h)
        };
        let pos = |row: f64, col: f64| {
            PhysicalPosition::new(
                col * cw as f64 + cw as f64 / 2.0,
                row * ch as f64 + ch as f64 / 2.0,
            )
        };
        app.cursor_pos = pos(5.0, 3.0);
        let anchor =
            app.tabs[0].panes[0]
                .session
                .start_selection(SelectionType::Simple, 5, 3, Side::Left);
        app.mouse.selecting = true;
        app.sel_pane = Some(id);
        app.drag_anchor = Some((anchor, Side::Left));
        app.cursor_pos = pos(8.0, 2.0);
        app.cursor_moved(app.cursor_pos);
        let before = selection_quads(&mut app);
        // scroll the session directly: no reextend hook runs
        app.tabs[0].panes[0].session.scroll_display_by(3);
        let after_scroll = selection_quads(&mut app);
        // a real mouse move afterwards re-maps the endpoint through the new offset
        app.cursor_pos = pos(6.0, 6.0);
        app.cursor_moved(app.cursor_pos);
        let after_move = selection_quads(&mut app);
        eprintln!(
            "no-reextend: before={before:?} after_scroll={after_scroll:?} after_move={after_move:?}"
        );
        assert!(
            after_scroll.0 > 0,
            "content-anchored selection must survive the wheel"
        );
        assert!(after_move.0 > 0, "the drag must stay alive after the wheel");
    }

    #[test]
    fn arabic_drag_and_wheel_frames_keep_selection_quads() {
        use alacritty_terminal::index::Side;
        use alacritty_terminal::selection::SelectionType;
        let (mut app, id, _) = host(true);
        for _ in 0..40 {
            feed(&app, "مرحبا بالعالم هذا نص عربي\r\n".as_bytes());
        }
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w, r.cell_h)
        };
        let pos = |row: f64, col: f64| {
            PhysicalPosition::new(
                col * cw as f64 + cw as f64 / 2.0,
                row * ch as f64 + ch as f64 / 2.0,
            )
        };
        app.cursor_pos = pos(5.0, 3.0);
        let anchor =
            app.tabs[0].panes[0]
                .session
                .start_selection(SelectionType::Simple, 5, 3, Side::Left);
        app.mouse.selecting = true;
        app.sel_pane = Some(id);
        app.drag_anchor = Some((anchor, Side::Left));
        let q0 = selection_quads(&mut app);
        app.cursor_pos = pos(7.0, 10.0);
        app.cursor_moved(app.cursor_pos);
        let q1 = selection_quads(&mut app);
        app.cursor_pos = pos(8.0, 2.0);
        app.cursor_moved(app.cursor_pos);
        let q2 = selection_quads(&mut app);
        eprintln!("arabic plain drag: {q0:?} {q1:?} {q2:?}");
        app.mouse_wheel(winit::event::MouseScrollDelta::LineDelta(0.0, 1.0));
        let mut frames = vec![selection_quads(&mut app)];
        for _ in 0..100 {
            if app.tick_smooth_scroll().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(9));
            frames.push(selection_quads(&mut app));
        }
        eprintln!(
            "arabic wheel frames: {frames:?} offset={}",
            display_offset(&app)
        );
        app.cursor_pos = pos(4.0, 6.0);
        app.cursor_moved(app.cursor_pos);
        let q3 = selection_quads(&mut app);
        eprintln!("arabic post-wheel move: {q3:?}");
        assert!(
            q1.0 > 0 && q2.0 > 0,
            "arabic plain drag must draw selection"
        );
        assert!(
            frames.iter().all(|f| f.0 > 0),
            "arabic wheel frames lost the selection: {frames:?}"
        );
        assert_no_collapse_and_regrow(&frames);
        assert!(q3.0 > 0, "arabic post-wheel drag lost the selection");
    }

    /// Compare the x-extent of selection quads drawn through the visual
    /// snapshot vs the native-range fallback on the SAME shaped frame.
    /// On RTL rows the fallback must not land on the wrong side of the pane.
    #[test]
    fn arabic_fallback_quads_match_the_visual_positions() {
        use alacritty_terminal::index::Side;
        use alacritty_terminal::selection::SelectionType;
        let (mut app, id, _) = host(true);
        for _ in 0..40 {
            feed(&app, "مرحبا بالعالم هذا نص عربي\r\n".as_bytes());
        }
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w, r.cell_h)
        };
        let pos = |row: f64, col: f64| {
            PhysicalPosition::new(
                col * cw as f64 + cw as f64 / 2.0,
                row * ch as f64 + ch as f64 / 2.0,
            )
        };
        app.cursor_pos = pos(5.0, 3.0);
        let anchor =
            app.tabs[0].panes[0]
                .session
                .start_selection(SelectionType::Simple, 5, 3, Side::Left);
        app.mouse.selecting = true;
        app.sel_pane = Some(id);
        app.drag_anchor = Some((anchor, Side::Left));
        // a frame must exist before the drag maps can resolve
        selection_quads(&mut app);
        app.cursor_pos = pos(7.0, 10.0);
        app.cursor_moved(app.cursor_pos);
        // draw once so the frame maps exist, then capture the same frame twice
        selection_quads(&mut app);
        let rect = app.pane_rects()[0];
        let pane = &mut app.tabs[0].panes[0];
        pane.session
            .fill_frame(&mut pane.frame, Some((cw as u32, ch as u32)));
        let rows = pane.frame.rows;
        let line_dir = vec![bidi_ctl::ParagraphDir::Default; rows];
        let view = render::PaneView {
            rect,
            focused: true,
            cursor: config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            bidi_mode: bidi_ctl::BidiReorder::Full,
            line_dir: &line_dir,
            search_match: None,
            search_all: &[],
            marks: &pane.frame.marks,
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: bidi_ctl::ParagraphDir::Default,
        };
        let want = [80.0 / 255.0, 140.0 / 255.0, 1.0, 90.0 / 255.0];
        let x_extent = |out: &[gpu::Vertex]| -> (f32, f32) {
            let xs: Vec<f32> = out
                .iter()
                .filter(|v| v.color == want)
                .map(|v| v.pos[0])
                .collect();
            (
                xs.iter().cloned().fold(f32::INFINITY, f32::min),
                xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max),
            )
        };
        let visual = pane.visual_selection(pane.frame.selection.as_ref());
        assert!(visual.is_some(), "the shaped drag must have a visual range");
        let r = app.renderer.as_mut().unwrap();
        r.begin_frame();
        let mut with_visual = Vec::new();
        r.draw_pane_with_selection(&mut with_visual, &view, &pane.frame, visual);
        r.begin_frame();
        let mut fallback = Vec::new();
        r.draw_pane_with_selection(&mut fallback, &view, &pane.frame, None);
        let (vmin, vmax) = x_extent(&with_visual);
        let (fmin, fmax) = x_extent(&fallback);
        eprintln!(
            "visual x=[{vmin},{vmax}] fallback x=[{fmin},{fmax}] pane_w={}",
            rect.2
        );
        assert!(
            (vmin - fmin).abs() < cw && (vmax - fmax).abs() < cw,
            "fallback highlight is misplaced on the RTL row: visual=[{vmin},{vmax}] fallback=[{fmin},{fmax}]"
        );
    }

    /// The owner's live config: Cascadia Code NF at 16pt (Arabic rides the
    /// bundled fallback). Same sweep, their font.
    #[test]
    fn arabic_drag_sweep_with_the_owner_font() {
        use alacritty_terminal::index::Side;
        use alacritty_terminal::selection::SelectionType;
        let (mut app, id, _) = host(true);
        app.config.font_family = Some("Cascadia Code NF".into());
        app.config.font_size = Some(16.0);
        app.renderer = Some(render::Renderer::new(1.0, &app.config, 0.0));
        for _ in 0..40 {
            feed(&app, "مرحبا بالعالم هذا نص عربي\r\n".as_bytes());
        }
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w, r.cell_h)
        };
        let pos = |row: f64, col: f64| {
            PhysicalPosition::new(
                col * cw as f64 + cw as f64 / 2.0,
                row * ch as f64 + ch as f64 / 2.0,
            )
        };
        app.cursor_pos = pos(5.0, 3.0);
        let anchor =
            app.tabs[0].panes[0]
                .session
                .start_selection(SelectionType::Simple, 5, 3, Side::Left);
        app.mouse.selecting = true;
        app.sel_pane = Some(id);
        app.drag_anchor = Some((anchor, Side::Left));
        selection_quads(&mut app);
        let mut failures = Vec::new();
        for row in 0..12 {
            for col in [0.5, 3.0, 10.0, 20.0, 35.0, 39.5] {
                app.cursor_pos = pos(row as f64, col);
                app.cursor_moved(app.cursor_pos);
                let (q, visual, range) = selection_quads(&mut app);
                // the native-range fallback is legitimate (grid rows, or a
                // mapping the frame cannot resolve); what must never happen
                // is a frame with no selection at all
                if q == 0 {
                    failures.push((row, col, q, visual, range));
                }
            }
        }
        eprintln!("owner-font failures: {failures:?}");
        assert!(failures.is_empty(), "selection vanished at {failures:?}");
    }

    /// Sweep the pointer over mixed Arabic/ASCII/blank content during a held
    /// drag; report every frame where the visual path failed or no selection
    /// quad was drawn, and the x-extent of the quads (visual vs fallback).
    #[test]
    fn arabic_drag_sweep_reports_visual_failures() {
        use alacritty_terminal::index::Side;
        use alacritty_terminal::selection::SelectionType;
        let (mut app, id, _) = host(true);
        for i in 0..12 {
            match i % 3 {
                0 => feed(&app, "مرحبا بالعالم هذا نص عربي\r\n".as_bytes()),
                1 => feed(&app, "\r\n".as_bytes()),
                _ => feed(&app, format!("ascii line {i}\r\n").as_bytes()),
            }
        }
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w, r.cell_h)
        };
        let pos = |row: f64, col: f64| {
            PhysicalPosition::new(
                col * cw as f64 + cw as f64 / 2.0,
                row * ch as f64 + ch as f64 / 2.0,
            )
        };
        app.cursor_pos = pos(0.0, 3.0);
        let anchor =
            app.tabs[0].panes[0]
                .session
                .start_selection(SelectionType::Simple, 0, 3, Side::Left);
        app.mouse.selecting = true;
        app.sel_pane = Some(id);
        app.drag_anchor = Some((anchor, Side::Left));
        selection_quads(&mut app);
        let mut failures = Vec::new();
        for row in 0..12 {
            for col in [0.5, 3.0, 10.0, 20.0, 35.0, 39.5] {
                app.cursor_pos = pos(row as f64, col);
                app.cursor_moved(app.cursor_pos);
                let (q, visual, range) = selection_quads(&mut app);
                // endpoint == anchor is an empty selection by design; every
                // other cell must draw, through the visual range or the
                // native fallback
                if q == 0 && !(row == 0 && col == 3.0) {
                    failures.push((row, col, q, visual, range));
                }
            }
        }
        eprintln!("mixed-content failures (row, col, quads, visual, range): {failures:?}");
        assert!(failures.is_empty(), "selection vanished at {failures:?}");
    }

    #[test]
    fn wrapped_prose_drag_keeps_selection_quads() {
        use alacritty_terminal::index::Side;
        use alacritty_terminal::selection::SelectionType;
        let (mut app, id, _) = host(true);
        // long lines that wrap: presentation reflow owns these rows
        for i in 0..12 {
            feed(
                &app,
                format!("paragraph {i} with enough words to wrap across the forty column grid several times over\r\n").as_bytes(),
            );
        }
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w, r.cell_h)
        };
        let pos = |row: f64, col: f64| {
            PhysicalPosition::new(
                col * cw as f64 + cw as f64 / 2.0,
                row * ch as f64 + ch as f64 / 2.0,
            )
        };
        app.cursor_pos = pos(2.0, 3.0);
        let anchor =
            app.tabs[0].panes[0]
                .session
                .start_selection(SelectionType::Simple, 2, 3, Side::Left);
        app.mouse.selecting = true;
        app.sel_pane = Some(id);
        app.drag_anchor = Some((anchor, Side::Left));
        let q0 = selection_quads(&mut app);
        app.cursor_pos = pos(6.0, 10.0);
        app.cursor_moved(app.cursor_pos);
        let q1 = selection_quads(&mut app);
        app.cursor_pos = pos(9.0, 2.0);
        app.cursor_moved(app.cursor_pos);
        let q2 = selection_quads(&mut app);
        eprintln!("wrapped prose drag: {q0:?} {q1:?} {q2:?}");
        assert!(
            q1.0 > 0 && q2.0 > 0,
            "wrapped prose drag must draw selection"
        );
    }

    fn stale_fraction(app: &mut App, id: u64) {
        let mut st = scroll::PaneScroll::with_subline(0.4);
        let then = Instant::now()
            .checked_sub(Duration::from_millis(1_000))
            .unwrap_or_else(Instant::now);
        st.note_motion(then);
        app.smooth.insert(id, st);
    }

    fn fill_history(app: &App) {
        feed(app, "x\r\n".repeat(40).as_bytes());
    }

    #[test]
    fn new_output_at_the_bottom_clears_the_offset() {
        let (mut app, id, _) = host(false);
        stale_fraction(&mut app, id);
        app.wakeup(id);
        assert!(
            app.smooth.is_empty(),
            "a stale fraction at the bottom must go on output"
        );
    }

    #[test]
    fn new_output_while_scrolled_up_keeps_the_offset() {
        let (mut app, id, _) = host(false);
        fill_history(&app);
        app.tabs[0].panes[0].session.scroll_display_by(3);
        assert!(display_offset(&app) > 0);
        stale_fraction(&mut app, id);
        app.wakeup(id);
        let sub = app.smooth.get(&id).map(|s| s.subline).unwrap_or(0.0);
        assert!((sub - 0.4).abs() < 0.001, "scrolled-up offset was {sub}");
    }

    #[test]
    fn a_password_prompt_locks_the_tab_and_suspends_broadcast() {
        let (mut app, id, _) = host(false);
        // a second pane so broadcast has somewhere to leak
        let (session2, _) =
            term::Session::headless(TermSize { cols: 40, rows: 12 }, app.proxy.clone(), 1);
        app.tabs[0].panes.push(Pane {
            id: 1,
            session: session2,
            frame: pane_frame::PaneFrame::new(),
            visual_selection: None,
            command: String::new(),
            profile: None,
            last_output: None,
            progress: None,
            status: None,
            issues: Vec::new(),
            pass_lock: false,
            awake: awake::Wish::Nothing,
            ended: None,
            born: Instant::now(),
            mux: None,
        });
        app.tabs[0].broadcast = true;
        assert_eq!(app.broadcast_targets(), vec![1]);

        feed(&app, b"user@host's password: ");
        app.wakeup(id);
        assert!(app.tabs[0].panes[0].pass_lock);
        assert!(app.tabs[0].label().starts_with("🔒 "));
        assert!(
            app.broadcast_targets().is_empty(),
            "a secret must not broadcast"
        );

        // Enter through the real key path submits and unlocks at once
        let enter = Key::Named(NamedKey::Enter);
        app.type_key(
            keyroute::RoutedKey {
                logical: &enter,
                unmod: &enter,
                physical: winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::Enter),
                location: winit::keyboard::KeyLocation::Standard,
                text: None,
                repeat: false,
            },
            Instant::now(),
        );
        assert!(!app.tabs[0].panes[0].pass_lock);

        // a refused password re-prompts and re-arms
        feed(&app, b"\r\nSorry, try again.\r\nuser@host's password: ");
        app.wakeup(id);
        assert!(app.tabs[0].panes[0].pass_lock);
        // ordinary output clears it and broadcast resumes
        feed(&app, b"\r\nPS C:\\> ");
        app.wakeup(id);
        assert!(!app.tabs[0].panes[0].pass_lock);
        assert_eq!(app.broadcast_targets(), vec![1]);
    }

    #[test]
    fn an_alt_screen_line_is_not_a_password_prompt() {
        let (mut app, id, _) = host(false);
        feed(&app, b"\x1b[?1049hpassword: ");
        app.wakeup(id);
        assert!(!app.tabs[0].panes[0].pass_lock);
    }

    #[test]
    fn a_dropped_pane_asks_when_it_is_in_front_and_nothing_else_is_up() {
        let (mut app, id, _) = host(false);
        app.raise_waiting_reconnect();
        assert!(app.pending_paste.is_none(), "a live pane asks nothing");
        app.tabs[0].panes[0].ended = Some(Ended::Reconnect);
        app.cockpit = true;
        app.raise_waiting_reconnect();
        assert!(app.pending_paste.is_none(), "another overlay is up");
        app.cockpit = false;
        app.raise_waiting_reconnect();
        let card = app.pending_paste.as_ref().expect("the card is up");
        assert_eq!((card.kind, card.pane), (PendingKind::Reconnect, Some(id)));
    }

    #[test]
    fn entering_the_alt_screen_clears_a_resting_offset() {
        let (mut app, id, _) = host(false);
        // A live notch would survive output. Only the alt transition drops it.
        app.smooth_scroll_pane(id, 3.0, false);
        app.wakeup(id);
        assert!(app.smooth.contains_key(&id), "output ate a live notch");
        feed(&app, b"\x1b[?1049h");
        app.wakeup(id);
        assert!(
            app.smooth.is_empty(),
            "entering the alt screen left the offset"
        );
    }

    #[test]
    fn leaving_the_alt_screen_clears_a_resting_offset() {
        let (mut app, id, _) = host(false);
        feed(&app, b"\x1b[?1049h");
        app.wakeup(id);
        app.smooth_scroll_pane(id, 3.0, false);
        app.wakeup(id);
        assert!(app.smooth.contains_key(&id));
        feed(&app, b"\x1b[?1049l");
        app.wakeup(id);
        assert!(
            app.smooth.is_empty(),
            "leaving the alt screen left the offset"
        );
    }

    #[test]
    fn resize_clears_the_offset() {
        let mut app = bare();
        stale_fraction(&mut app, 1);
        stale_fraction(&mut app, 2);
        app.relayout_active();
        assert!(app.smooth.is_empty());
    }

    #[test]
    fn font_change_clears_the_offset() {
        let mut app = bare();
        stale_fraction(&mut app, 1);
        app.rebuild_renderer();
        assert!(app.smooth.is_empty());
    }

    /// Wheel-up while output is streaming. On b3746d5 every wakeup at the
    /// bottom called `drop_smooth`, so the notch never became a line.
    #[test]
    fn wheel_up_followed_by_output_wakeups_still_scrolls() {
        let (mut app, id, _) = host(false);
        fill_history(&app);
        app.smooth_scroll_pane(id, 3.0, false);
        // The loop finishes in microseconds, so a fresh `last_motion` would
        // keep the notch even if `scrolling` ignored `pending`. Age the
        // touch: only the pending notch may protect it from the wakeups.
        let aged = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        app.smooth.get_mut(&id).unwrap().note_motion(aged);
        for _ in 0..40 {
            app.smooth_at = Some(Instant::now() - Duration::from_millis(16));
            app.tick_smooth_scroll();
            app.wakeup(id);
        }
        let offset = display_offset(&app);
        assert!(
            offset >= 1,
            "output wiped the wheel; display offset stayed {offset}"
        );
    }

    #[test]
    fn a_slow_touchpad_drag_survives_output_at_the_bottom() {
        let (mut app, id, _) = host(false);
        fill_history(&app);
        for _ in 0..20 {
            app.smooth_scroll_pane(id, 0.1, true);
            app.wakeup(id);
        }
        let offset = display_offset(&app);
        assert!(
            offset >= 1,
            "slow touch motion was cleared before a line, offset {offset}"
        );
    }

    #[test]
    fn a_partial_offset_reports_the_shifted_row() {
        let (mut app, id, written) = host(true);
        feed(&app, b"\x1b[?1000h\x1b[?1006h");
        let mode = app.mode_of(id);
        assert!(mode.contains(TermMode::MOUSE_REPORT_CLICK));
        assert!(mode.contains(TermMode::SGR_MOUSE));
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w, r.cell_h)
        };
        app.smooth.insert(id, scroll::PaneScroll::with_subline(0.4));
        let shift = scroll::offset_px(0.4, ch);
        assert!(shift >= 2, "cell {ch} shifted only {shift}px");
        let x = cw as f64 * 2.0 + 1.0;
        let y = ch as f64 + 1.0;
        assert_eq!((x / cw as f64).floor() as usize, 2);
        assert_eq!((y / ch as f64).floor() as usize, 1);
        app.cursor_pos = PhysicalPosition::new(x, y);
        let hit = app.locate(app.cursor_pos).unwrap();
        assert_eq!(hit.2, 0, "locate ignored the offset");
        assert!(app.try_report_press(mouse::Btn::Left));
        assert_eq!(written.wait(), b"\x1b[<0;3;1M");

        app.smooth.remove(&id);
        app.cursor_pos = PhysicalPosition::new(x, y);
        let hit = app.locate(app.cursor_pos).unwrap();
        assert_eq!(hit.2, 1);
        assert!(app.try_report_press(mouse::Btn::Left));
        assert_eq!(written.wait(), b"\x1b[<0;3;2M");
    }

    #[test]
    fn the_peek_sliver_is_not_reported_as_the_top_row() {
        let (mut app, id, _) = host(true);
        feed(&app, b"\x1b[?1000h\x1b[?1006h");
        let ch = app.renderer.as_ref().unwrap().cell_h;
        app.smooth.insert(id, scroll::PaneScroll::with_subline(0.4));
        let shift = scroll::offset_px(0.4, ch) as f64;
        let y = 1.0;
        assert!(shift > y, "no peek sliver: shift {shift}");
        assert_eq!((y / ch as f64).floor() as usize, 0);
        app.cursor_pos = PhysicalPosition::new(4.0, y);
        let hit = app.locate(app.cursor_pos).unwrap();
        assert_eq!(hit.2, -1);
        assert!(!app.try_report_press(mouse::Btn::Left));
    }

    #[test]
    fn history_row_click_keeps_the_grid_column_when_reordering_is_off() {
        let (mut app, id, _) = host(true);
        let ch = app.renderer.as_ref().unwrap().cell_h;
        app.smooth.insert(id, scroll::PaneScroll::with_subline(0.5));
        let shift = scroll::offset_px(0.5, ch);
        assert!(shift >= 4, "cell {ch} shift {shift}");
        let rect = app.pane_rects()[0];
        app.renderer
            .as_mut()
            .unwrap()
            .plant_hit(rect, scroll::PEEK_ROW, 0, rect.2.max(1), 7);
        {
            let mut meta = app.tabs[0].panes[0].session.test_meta();
            meta.running_cmd = "demo".into();
        }
        app.cursor_pos = PhysicalPosition::new(2.0, 1.0);
        let on = app.locate(app.cursor_pos).unwrap();
        assert_eq!(on.2, -1);
        assert_eq!(on.3, 7, "implicit mode uses the shaped column");
        {
            let mut meta = app.tabs[0].panes[0].session.test_meta();
            meta.bidi_mut().mode = bidi_ctl::BidiMode::Explicit;
        }
        let off = app.locate(app.cursor_pos).unwrap();
        assert_eq!(off.2, -1);
        assert_eq!(off.3, 0, "explicit BDSM stays on the grid column");
    }
}

#[cfg(test)]
mod tap_plan_tests {
    use super::*;

    #[test]
    fn the_tap_waits_out_a_quiet_prompt_then_alternates() {
        let t0 = Instant::now();
        let mut plan = TapPlan::new(3);
        assert!(
            plan.poll(t0, false, Some(t0)).is_none(),
            "renderer not ready"
        );
        match plan.poll(t0, true, Some(t0)).unwrap() {
            TapStep::Wait(at) => assert_eq!(at, t0 + TAP_QUIET),
            other => panic!("expected a quiet wait, got {other:?}"),
        }
        // a later chunk of the prompt starts the quiet window over
        let later = t0 + std::time::Duration::from_millis(400);
        match plan.poll(later, true, Some(later)).unwrap() {
            TapStep::Wait(at) => assert_eq!(at, later + TAP_QUIET),
            other => panic!("expected the quiet window to move, got {other:?}"),
        }
        let go = later + TAP_QUIET;
        match plan.poll(go, true, Some(later)).unwrap() {
            TapStep::Send { backspace, wake } => {
                assert!(!backspace, "the first key is a");
                assert_eq!(wake, Some(go + TAP_GAP));
            }
            other => panic!("expected the first key, got {other:?}"),
        }
        // inside the gap the next key is not sent yet
        match plan
            .poll(go + std::time::Duration::from_millis(10), true, Some(go))
            .unwrap()
        {
            TapStep::Wait(at) => assert_eq!(at, go + TAP_GAP),
            other => panic!("expected to wait out the gap, got {other:?}"),
        }
        match plan.poll(go + TAP_GAP, true, Some(go)).unwrap() {
            TapStep::Send { backspace, wake } => {
                assert!(backspace, "the second key is Backspace");
                assert_eq!(wake, Some(go + TAP_GAP + TAP_GAP));
            }
            other => panic!("expected Backspace, got {other:?}"),
        }
        let third = go + TAP_GAP + TAP_GAP;
        match plan.poll(third, true, Some(go)).unwrap() {
            TapStep::Send { backspace, wake } => {
                assert!(!backspace);
                assert!(wake.is_none(), "the last key does not schedule another");
            }
            other => panic!("expected the last key, got {other:?}"),
        }
        assert!(plan.poll(third + TAP_GAP, true, Some(go)).is_none());
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    fn dev_profile() -> config::ProfileConfig {
        config::ProfileConfig {
            name: "Dev".into(),
            command: Some("pwsh.exe".into()),
            cwd: Some(r"C:\src".into()),
            env: [("RUST_LOG".to_string(), "debug".to_string())]
                .into_iter()
                .collect(),
            color: Some("#2e7d32".into()),
            badge: Some("DEV".into()),
            ..config::ProfileConfig::default()
        }
    }

    fn detected(name: &str, command: &str) -> shells::Shell {
        shells::Shell {
            name: name.into(),
            command: command.into(),
            ..shells::Shell::default()
        }
    }

    #[test]
    fn custom_profile_rows_use_the_name_and_carry_the_badge() {
        let merged = profiles::merge(
            &[detected("PowerShell", "powershell.exe")],
            &[dev_profile()],
        );
        let rows = shell_menu_rows(&merged, "powershell.exe");
        // Detected rows keep their command token and their default marker.
        assert!(rows[0].0 == PaletteRow::Shell("powershell.exe".into()));
        // The custom row is selected by name, so its cwd/env can be found
        // again when Enter is pressed, even beside a profile with the same
        // command.
        assert!(rows[1].0 == PaletteRow::Shell("Dev".into()));
        assert!(rows[1].1.contains("Dev"));
        assert!(rows[1].1.contains("DEV"));
        let profile = shells::find_profile(&merged, "Dev").unwrap();
        assert_eq!(profile.cwd.as_deref(), Some(r"C:\src"));
        assert_eq!(profile.color, Some((0x2e, 0x7d, 0x32)));
        assert_eq!(profile.env.len(), 1);

        let palette = palette_extras(&merged, &[], &[]);
        assert!(palette.iter().any(|(row, label)| {
            *row == PaletteRow::Shell("Dev".into()) && label.contains("Dev")
        }));
    }

    #[test]
    fn config_profiles_merge_into_the_picker_and_reload_replaces_them() {
        let cfg = config::UserConfig {
            profiles: vec![dev_profile()],
            ..config::UserConfig::default()
        };
        let mut app = App::new(test_proxy(), cfg, None, None);
        app.detected_shells = vec![detected("PowerShell", "powershell.exe")];
        app.refresh_shell_profiles();
        assert_eq!(app.shell_profiles.len(), 2);
        assert!(app
            .shell_profiles
            .iter()
            .any(|s| s.custom && s.name == "Dev"));

        // A config reload that drops the profile drops the row too; the
        // detected inventory is not re-probed to do it.
        app.config.profiles.clear();
        app.refresh_shell_profiles();
        assert_eq!(app.shell_profiles.len(), 1);
        assert!(!app.shell_profiles.iter().any(|s| s.custom));

        // An elevated window never merges config-defined commands.
        app.config.profiles.push(dev_profile());
        app.elevated = true;
        app.refresh_shell_profiles();
        assert_eq!(app.shell_profiles.len(), 1);
        assert!(app.shell_profiles.iter().all(|s| !s.custom));
    }
}

#[cfg(test)]
mod quick_open_tests {
    use super::*;

    #[test]
    fn quick_open_rows_match_title_command_host_and_directory() {
        let row = (
            PaletteRow::QuickTab(2, 1),
            quick_open_label(
                "#3.2",
                "prod",
                "ssh.exe root@example.test",
                "cargo test",
                r"C:\src\bayan",
            ),
        );
        assert!(row.1.contains("prod"));
        assert!(row.1.contains("root@example.test"));
        assert!(row.1.contains("cargo test"));
        assert!(row.1.contains(r"C:\src\bayan"));
        for query in ["prod", "example.test", "cargo", "bayan"] {
            assert_eq!(filter_palette_rows(vec![row.clone()], query).len(), 1);
        }
        assert!(filter_palette_rows(vec![row], "no-such-session").is_empty());

        // Empty and duplicate details do not make a noisy row.
        assert_eq!(quick_open_label("#1", "tab", "", "", ""), "#1 · tab");
        assert_eq!(quick_open_label("#1", "tab", "tab", "", ""), "#1 · tab");

        // tabs with one title and command still differ, and a split tab
        // names its pane
        assert_eq!(tab_number(0, 0, 1), "#1");
        assert_eq!(tab_number(13, 0, 1), "#14");
        assert_eq!(tab_number(2, 1, 2), "#3.2");
    }

    #[test]
    fn global_search_uses_literal_queries_and_an_explicit_regex_prefix() {
        assert_eq!(global_query_mode("ERROR"), ("ERROR", false));
        assert_eq!(global_query_mode("  ERROR|FAIL  "), ("ERROR|FAIL", false));
        assert_eq!(global_query_mode("re:ERROR|FAIL"), ("ERROR|FAIL", true));
        assert_eq!(global_query_mode("re:"), ("", true));
    }
}
