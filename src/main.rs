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
mod agent;
mod agent_mcp;
mod aliases;
mod app;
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
mod compose;
mod config;
mod config_watch;
mod containers;
mod context_menu;
mod copyclean;
mod copymode;
mod ctl;
mod damage;
mod dialog;
mod diff;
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
mod new_lines;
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
mod ports;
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
mod tasks;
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
#[path = "../vendor/portable-pty/src/win/inherit_env.rs"]
mod inherit_env;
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
///
/// Arabic is written with and without its hamzas, and its last letter two ways:
/// `الى` has to find `إلى`, and `مكتبه` has to find `مكتبة`.
fn literal_pattern(query: &str) -> String {
    let bare: String = query.chars().filter(|c| !bidi::is_combining(*c)).collect();
    let bare = if bare.is_empty() { query } else { &bare };
    let mut pattern = String::new();
    for part in bare.split_inclusive(|c| project_search::spellings(c).is_some()) {
        let last = part.chars().next_back().unwrap_or_default();
        match project_search::spellings(last) {
            Some(class) => {
                pattern += &term::regex_escape(&part[..part.len() - last.len_utf8()]);
                pattern += class;
            }
            None => pattern += &term::regex_escape(part),
        }
    }
    pattern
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
    /// The running containers, asked for when a list of shells opened.
    Containers(Vec<shells::Shell>),
    /// Settings could not be saved to a file, or taken from one.
    SettingsFileFailed {
        save: bool,
        error: String,
    },
    /// The project's tasks, for the list that opened as number `gen`.
    Tasks {
        gen: u64,
        tasks: Vec<tasks::Task>,
    },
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
    /// Pane `id`'s program set a title (OSC 0 and 2); empty takes it back.
    Title(u64, String),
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
    /// What changed in the repository, for the view that is open.
    Diff(diff::Reply),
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
    /// One line from a program that asks for tabs of its own, and the process
    /// Windows says it is.
    Agent {
        pid: u32,
        line: String,
        tx: std::sync::mpsc::Sender<String>,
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

impl BlockedLink {
    /// Something the user has to know, with nothing to confirm.
    fn note(reason: impl Into<String>, shown: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            shown: shown.into(),
            confirm: None,
            is_app_error: false,
        }
    }

    /// The same for something that failed.
    fn error(reason: impl Into<String>, shown: impl Into<String>) -> Self {
        Self {
            is_app_error: true,
            ..Self::note(reason, shown)
        }
    }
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
    /// An agent asks to open tabs of its own (`agent.rs`).
    Agent,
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
            Self::Agent => Some(tr(
                "السماح لهذا الوكيل بفتح تبويبات؟",
                "Let this agent open tabs?",
            )),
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
    /// What its program calls itself ([`program_title`]).
    program_title: Option<String>,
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
    /// A pane whose program has just started.
    fn new(id: u64, session: Session, command: impl Into<String>) -> Self {
        Self {
            id,
            session,
            frame: pane_frame::PaneFrame::new(),
            visual_selection: None,
            command: command.into(),
            profile: None,
            last_output: None,
            progress: None,
            status: None,
            issues: Vec::new(),
            pass_lock: false,
            awake: awake::Wish::Nothing,
            ended: None,
            program_title: None,
            born: Instant::now(),
            mux: None,
        }
    }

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

/// The title a program gave its terminal, as a tab can show it. Windows starts
/// every console with the path of its program, and cmd puts that path before the
/// command it runs: neither says anything the tab does not say already.
fn program_title(raw: &str) -> Option<String> {
    let exe = |s: &str| s.contains('\\') && s.trim_end().to_ascii_lowercase().ends_with(".exe");
    match raw.split_once(" - ") {
        Some((path, command)) if exe(path) => clean_tab_name(command),
        _ if exe(raw) => None,
        _ => clean_tab_name(raw),
    }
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
    /// let Claude Code open tabs of its own, and write how to tell it
    ConnectClaude,
    /// open the tasks of the project this pane stands in
    OpenTasks,
    /// one list for the shell, the folder and the place of a new terminal
    OpenNewTerminal,
    NewTerminal(app::new_terminal::Step),
    SaveSettingsAs,
    OpenSettingsFrom,
    /// write this one's command at the prompt
    Task(tasks::Task),
    /// open the list of ports in use
    OpenPorts,
    /// what can be done about this one
    Port(ports::Listener),
    PortBrowse(ports::Listener),
    /// end the program that holds it
    PortStop(ports::Listener),
    /// bring this pane on screen
    ShowPane(u64),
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
const LIST_ROWS: [PaletteRow; 22] = [
    PaletteRow::ConnectClaude,
    PaletteRow::OpenNewTerminal,
    PaletteRow::OpenTasks,
    PaletteRow::OpenPorts,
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
    PaletteRow::SaveSettingsAs,
    PaletteRow::OpenSettingsFrom,
    PaletteRow::SpellToggle,
    PaletteRow::SuggestToggle,
    PaletteRow::CompleteToggle,
    PaletteRow::BranchToggle,
];

fn list_row_label(row: &PaletteRow, lang: lang::Lang) -> Option<&'static str> {
    use lang::pick;
    Some(match row {
        PaletteRow::ConnectClaude => pick(
            lang,
            "ربط Claude Code ببيان",
            "Connect Claude Code to Bayan",
        ),
        PaletteRow::OpenNewTerminal => pick(lang, "طرفية جديدة…", "New terminal…"),
        PaletteRow::SaveSettingsAs => {
            pick(lang, "حفظ الإعدادات في ملف…", "Save the settings to a file…")
        }
        PaletteRow::OpenSettingsFrom => pick(
            lang,
            "استعادة الإعدادات من ملف…",
            "Load settings from a file…",
        ),
        PaletteRow::OpenTasks => pick(lang, "مهام المشروع", "Project tasks"),
        PaletteRow::OpenPorts => pick(lang, "المنافذ المستخدمة", "Ports in use"),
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
    let more = tr("طرفية جديدة…", "New terminal…");
    rows.push((PaletteRow::OpenNewTerminal, more.to_string()));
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
    /// The build, test and run commands of the pane's project.
    Tasks,
    /// A shell, a folder, and where they open.
    NewTerminal,
    NewTerminalShell,
    /// The query may be a whole path.
    NewTerminalFolder,
    /// Every listening port and its program.
    Ports,
    /// What can be done about one of them.
    Port,
    /// Finished commands of every pane.
    History,
    /// Ctrl+Shift+R or the group menu: the query is the new name.
    Rename(RenameTarget),
    /// The pane's right-click menu, anchored at this window point.
    ContextMenu {
        at: (f64, f64),
    },
    /// The tab bar's shell list, anchored under the pointer.
    ShellMenu {
        at: (f64, f64),
    },
    /// A menu whose rows were made when it opened: a tab's own, and the one
    /// of the bar's menu button.
    TabMenu {
        at: (f64, f64),
    },
    /// A menu opened by a row of the menu under it.
    SubMenu {
        at: (f64, f64),
    },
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

/// What stands at the top of the palette: its tabs with one of them open, or
/// the name of a list of one job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteHead {
    Tabs(usize),
    Title(&'static str),
}

fn palette_head(mode: PaletteMode) -> PaletteHead {
    if let Some(tab) = palette_tab(mode) {
        return PaletteHead::Tabs(tab);
    }
    let opened_by = match mode {
        PaletteMode::NewTerminalShell => return PaletteHead::Title(tr("الصدفة", "Shell")),
        PaletteMode::NewTerminalFolder => return PaletteHead::Title(tr("المجلد", "Folder")),
        PaletteMode::NewTerminal => Some(PaletteRow::OpenNewTerminal),
        PaletteMode::Tasks => Some(PaletteRow::OpenTasks),
        PaletteMode::Ports | PaletteMode::Port => Some(PaletteRow::OpenPorts),
        PaletteMode::SshHosts | PaletteMode::AddSshHost => Some(PaletteRow::OpenSsh),
        PaletteMode::SftpHosts | PaletteMode::Sftp | PaletteMode::SftpUpload => {
            Some(PaletteRow::OpenSftp)
        }
        PaletteMode::Forwards => Some(PaletteRow::OpenForwards),
        PaletteMode::Snippets => Some(PaletteRow::OpenSnippets),
        PaletteMode::PasteHistory => Some(PaletteRow::OpenPasteHistory),
        PaletteMode::PasteTransform => Some(PaletteRow::OpenPasteTransform),
        PaletteMode::OutputLines => Some(PaletteRow::OpenOutputLines),
        PaletteMode::Layouts | PaletteMode::SaveLayout => Some(PaletteRow::OpenLayouts),
        PaletteMode::Telnet => Some(PaletteRow::OpenTelnet),
        _ => None,
    };
    let title = opened_by.and_then(|row| list_row_label(&row, lang::get()));
    PaletteHead::Title(title.map_or_else(screen_reader::palette_name, |t| t.trim_end_matches('…')))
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
    // one Arabic part would turn the whole row around, number and folder too
    let parts: Vec<_> = parts.iter().map(|part| lang::part(part)).collect();
    lang::keys_line(&parts.join(" · "))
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
    head: PaletteHead,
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
    /// What changed, line by line, while that view is open.
    diff: Option<diff::View>,
    diff_seq: u64,
    compose: compose::Compose,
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
    /// The running containers as of the last list of shells.
    containers: Vec<shells::Shell>,
    asking_containers: bool,
    new_terminal: app::new_terminal::NewTerminal,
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
    /// The agents' pipe is open: see `serve_agents`.
    agents_served: bool,
    agents: agent::Agents,
    /// Whose card `PendingKind::Agent` is.
    agent_card: Option<String>,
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
        new_lines::set_triggers(!triggers.is_empty());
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
            diff: None,
            diff_seq: 0,
            compose: compose::Compose::default(),
            menu_word: None,
            card_shown: None,
            right_paste: None,
            spell_fix: None,
            theme_preview: None,
            detected_shells: Vec::new(),
            shell_profiles: Vec::new(),
            shell_profiles_ready: false,
            containers: Vec::new(),
            asking_containers: false,
            new_terminal: app::new_terminal::NewTerminal::default(),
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
            agents_served: false,
            agents: agent::Agents::default(),
            agent_card: None,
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
            Changes => self.open_diff(None),
            Compose => self.toggle_compose(),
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

    fn report_error(&mut self, reason: &str, detail: &str) {
        eprintln!("bayan: {reason}: {detail}");
        self.blocked_link = Some(BlockedLink::error(
            reason,
            link::preview_with(detail, 240, |c| c != '\n' && link::is_forbidden(c)),
        ));
        self.request_redraw();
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
            self.blocked_link = Some(BlockedLink::error(title, body));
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

    /// OSC 52 may write only from the focused pane of the active tab.
    fn osc52_pane_is_focused(&self, id: u64) -> bool {
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        let ids: Vec<u64> = tab.panes.iter().map(|p| p.id).collect();
        crate::osc52_pane_is_focused(&[(tab.focused, ids.as_slice())], 0, id)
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
        self.edit_local_line(path, 1);
    }

    fn edit_local_line(&mut self, path: &std::path::Path, line: u32) {
        let shown = path.display().to_string();
        let editor = elevate::configured_editor(self.elevated, self.config.editor.as_deref());
        match link::edit_local(&shown, line, editor) {
            link::Action::Refuse { reason, shown } => self.refuse_link(reason, &shown),
            action => self.spawn_link_open(action),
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
            UserEvent::Containers(found) => self.set_containers(found),
            UserEvent::SettingsFileFailed { save, error } => {
                self.settings_file_failed(save, &error)
            }
            UserEvent::Tasks { gen, tasks } => self.show_tasks(gen, tasks),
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
            UserEvent::Agent { pid, line, tx } => {
                let _ = tx.send(self.agent_handle(pid, &line, el));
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
            UserEvent::Title(id, title) => {
                let title = program_title(&title);
                if let Some((ti, pi)) = self.find_pane(id) {
                    let tab = &mut self.tabs[ti];
                    if tab.panes[pi].program_title != title {
                        tab.panes[pi].program_title = title;
                        if tab.focused == pi
                            && self.config.tab_title_mode() == config::TabTitleMode::Command
                        {
                            self.refresh_tab_title(ti);
                            self.request_redraw();
                        }
                    }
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
                if self.renderer.is_none() {
                    // the first frame that can draw a cursor at all
                    self.restart_blink();
                }
                self.renderer = Some(r);
                // a theme edited in config.json comes this way
                self.publish_colors();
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
            UserEvent::Diff(reply) => self.diff_answered(reply),
            UserEvent::Git(reply) => self.git_answered(reply),
            UserEvent::Picture(pane, saved) => self.picture_saved(pane, saved),
            UserEvent::Spelled(word, verdict) => {
                if self.speller.answered(word, verdict) {
                    self.request_redraw();
                }
            }
            UserEvent::LinkFailed { reason, shown } => {
                self.blocked_link = Some(BlockedLink::note(reason, link::preview(&shown, 160)));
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
        let diff = if shown { self.step_diff(now) } else { None };
        let side = side.into_iter().chain(diff).min();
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
    dialog::show(owner, &format!("{title}\n{detail}"), true);
}

#[cfg(windows)]
fn show_info_dialog(text: &str) {
    dialog::show(None, text, false);
}

/// A command line Bayan does not understand: said in the console it was typed
/// in, to the script that ran it, or in a window when there is neither.
fn show_mistake(error: &str) {
    let text = cli::mistake(error);
    // the direction marks are for the window
    let plain = text.replace(['\u{202A}', '\u{202C}'], "");
    if cli::errors_are_read() {
        eprintln!("bayan: {plain}");
    } else if !cli::write_console(&plain) {
        #[cfg(windows)]
        dialog::show(None, &text, true);
    }
}

/// The language chosen in the settings, for a run that opens no window.
/// Other consoles draw Arabic and Hebrew letters in the wrong order, so in
/// one of those a right-to-left reader gets English.
fn use_configured_language() {
    let chosen = config::load().ok().and_then(|cfg| cfg.language);
    lang::set(lang::Lang::from_config(chosen.as_deref()));
    let ours = std::env::var_os("TERM_PROGRAM").is_some_and(|name| name == "Bayan");
    if lang::rtl() && !ours && cli::from_console() {
        lang::set(lang::Lang::En);
    }
}

/// Help, version, and menu registration have no terminal yet. A console
/// parent (cmd) sees the text; Explorer gets a dialog instead of silence.
fn present(text: &str) {
    #[cfg(windows)]
    {
        // The dialog is for someone who started this from Explorer. A script
        // cannot press its button and would wait for ever.
        let out = cli::stdout_kind();
        if out == cli::Output::Captured {
            cli::write_answer(text.trim_end());
        } else if !cli::write_console(text) && out == cli::Output::None {
            show_info_dialog(text);
        }
    }
    #[cfg(not(windows))]
    cli::write_console(text);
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
    win32::take_ctrl_c();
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
    let args = || std::env::args_os().skip(1);
    let action = cli::parse(args()).or_else(|_| {
        // Once more, to say what is wrong in the chosen language.
        use_configured_language();
        cli::parse(args())
    });
    let action = match action {
        Ok(action) => action,
        Err(error) => {
            show_mistake(&error);
            std::process::exit(1)
        }
    };
    match action {
        cli::CliAction::Help => {
            use_configured_language();
            present(&cli::help());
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
        cli::CliAction::Mcp => {
            agent_mcp::serve();
            Ok(())
        }
        cli::CliAction::Launch(launch) => {
            // A configured always-elevated profile applies only to a plain
            // launch. The ordinary UAC path below still validates the name
            // against detected shells before any prompt is shown.
            let cfg = config::load().unwrap_or_default();
            // for an error before the window, which `run` would say it in
            lang::set(lang::Lang::from_config(cfg.language.as_deref()));
            let automatic = elevate::automatic_elevation(&launch, cfg.elevated_profile.as_deref());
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
    app.serve_agents();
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
#[path = "tests/tests.rs"]
mod tests;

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
#[path = "tests/m38_tests.rs"]
mod m38_tests;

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
#[path = "tests/scroll_app_tests.rs"]
mod scroll_app_tests;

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
#[path = "tests/profile_tests.rs"]
mod profile_tests;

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
        let plain = |label: String| -> String {
            let mark = |c: &char| matches!(c, '\u{200f}' | '\u{2068}' | '\u{2069}');
            label.chars().filter(|c| !mark(c)).collect()
        };
        assert_eq!(plain(quick_open_label("#1", "tab", "", "", "")), "#1 · tab");
        assert_eq!(
            plain(quick_open_label("#1", "tab", "tab", "", "")),
            "#1 · tab"
        );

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
