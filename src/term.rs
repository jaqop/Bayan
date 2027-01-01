//! PTY session + terminal state: ConPTY via portable-pty, VT emulation via
//! alacritty_terminal. Mirrors EasyTer's proven architecture: a reader thread
//! feeds the emulator behind a mutex and nudges the UI thread to repaint.

mod history;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::time::Instant;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::Column;
use alacritty_terminal::selection::Selection;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use base64::Engine;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use winit::event_loop::EventLoopProxy;

use crate::UserEvent;

pub const DEFAULT_SHELL: &str = "powershell.exe";
const MAX_CARRY: usize = 4096;
/// Bytes one PTY `read` pulls. Named so the OSC 52 transport bound and the
/// reader share it. A terminated OSC 52 in one read is about 48 KiB, or
/// about 51 KiB when the opener is still inside [`MAX_CARRY`].
const PTY_READ: usize = 64 * 1024;

/// The directory Bayan itself was started in — a shortcut's "Start in" field,
/// which is the standard way to say where a terminal should open.
///
/// It used to be ignored outright, with the reasoning that Windows often hands
/// a process `C:\Windows\System32`, which nobody wants a shell to open in.
/// True, but throwing away every launcher directory to dodge that one case
/// silently broke the shortcut field. So: honour it, unless it sits under the
/// Windows directory.
///
/// NEW-03: the launcher directory goes through the same gate as every other
/// start directory — `accept_local_cwd` (no UNC, device or `\\?\` form) and
/// `usable_spawn_dir` (local drive, not a reparse point, exists) — before it
/// is used. Bayan's own folder is skipped too: Explorer hands a process the
/// exe's directory, and a shell opened in Downloads would let cmd.exe run a
/// planted `git.bat` there when the user types `git`.
fn launcher_dir() -> Option<String> {
    let cwd = std::env::current_dir().ok()?;
    let cwd = cwd.to_str()?.to_string();
    let win = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().and_then(|p| p.to_str()).map(str::to_string));
    launcher_dir_from(&cwd, &win, exe_dir.as_deref(), usable_spawn_dir)
}

/// The pure decision behind `launcher_dir`, with the filesystem probe
/// injected so it is testable without the directories.
fn launcher_dir_from(
    cwd: &str,
    win: &str,
    exe_dir: Option<&str>,
    usable: impl Fn(&str) -> bool,
) -> Option<String> {
    let dir = accept_local_cwd(cwd)?;
    if is_under(&dir, win) {
        return None;
    }
    if exe_dir.is_some_and(|e| same_dir(&dir, e)) {
        return None;
    }
    usable(&dir).then_some(dir)
}

/// Same directory, compared the Windows way (case, separators, a trailing
/// backslash, the `\\?\` prefix).
fn same_dir(a: &str, b: &str) -> bool {
    let norm = |p: &str| {
        let p = strip_verbatim(p).to_lowercase().replace('/', "\\");
        p.trim_end_matches('\\').to_string()
    };
    norm(a) == norm(b)
}

/// `\\?\C:\x` → `C:\x`. Only the drive form; `\\?\UNC\…` is left as it is
/// (and `accept_local_cwd` refuses it anyway).
fn strip_verbatim(p: &str) -> &str {
    match p.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest,
        _ => p,
    }
}

/// Case-insensitive "is `path` inside `root`" — Windows paths are not
/// case-sensitive, so a plain starts_with would miss `c:\windows\system32`.
/// The verbatim `\\?\C:\…` form is understood (NEW-03).
fn is_under(path: &str, root: &str) -> bool {
    let (p, r) = (
        strip_verbatim(path).to_lowercase().replace('/', "\\"),
        strip_verbatim(root).to_lowercase().replace('/', "\\"),
    );
    let r = r.trim_end_matches('\\');
    p == r || p.starts_with(&format!("{r}\\"))
}

/// Split a stored command line into program + arguments.
///
/// Splitting on the first space is WRONG: a hand-edited config may hold
/// `C:\Program Files\PowerShell\7\pwsh.exe`, whose program name contains two
/// spaces. So find the program by its `.exe` boundary (or an explicit quote),
/// and only then treat the remainder as arguments.
///
/// BAYAN-016: the boundary is a `.exe` followed by whitespace or the end of
/// the line — `C:\tools\app.exe.d\run.exe` is not cut inside a directory
/// name — and when there are several, the first one whose prefix is a real
/// program wins: a bare name (`wsl.exe`), or a path that exists. An argument
/// that itself ends in `.exe` (`pwsh.exe -File C:\x\setup.exe`) therefore
/// stays an argument.
pub fn split_command(cmd: &str) -> (String, Vec<String>) {
    split_command_with(cmd, |p| std::path::Path::new(p).is_file())
}

/// Split arguments, grouping a double-quoted run into one token so a spaced
/// path (`-i "C:\Users\First Last\.ssh\id_rsa"`) survives the round trip.
/// Backslashes are literal (Windows paths); a quote toggles grouping, and a
/// doubled one inside a group is a quote (`ssh::command_line`). Unquoted
/// input splits on whitespace exactly as before.
fn split_args_quoted(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = false;
    let mut has = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' && quote && chars.peek() == Some(&'"') {
            chars.next();
            cur.push('"');
        } else if c == '"' {
            quote = !quote;
            has = true;
        } else if c.is_whitespace() && !quote {
            if has {
                out.push(std::mem::take(&mut cur));
                has = false;
            }
        } else {
            cur.push(c);
            has = true;
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// `split_command` with the existence probe injected, so the boundary rule
/// is testable without the files.
fn split_command_with(cmd: &str, exists: impl Fn(&str) -> bool) -> (String, Vec<String>) {
    let c = cmd.trim();
    let split_args = split_args_quoted;
    // "quoted program" args…
    if let Some(rest) = c.strip_prefix('"') {
        if let Some(i) = rest.find('"') {
            return (rest[..i].to_string(), split_args(&rest[i + 1..]));
        }
    }
    // …otherwise the program ends at a ".exe" that ends a word
    let lower = c.to_ascii_lowercase();
    let boundaries: Vec<usize> = lower
        .match_indices(".exe")
        .map(|(i, _)| i + 4)
        .filter(|&end| c[end..].chars().next().is_none_or(char::is_whitespace))
        .collect();
    let pick = boundaries
        .iter()
        .copied()
        .find(|&end| {
            let prog = &c[..end];
            !prog.contains(['\\', '/']) || exists(prog)
        })
        .or_else(|| boundaries.first().copied());
    if let Some(end) = pick {
        return (c[..end].to_string(), split_args(&c[end..]));
    }
    let mut it = c.split_whitespace();
    (
        it.next().unwrap_or(c).to_string(),
        it.map(str::to_string).collect(),
    )
}

/// R-08: the environment variable the nonce travels in. The setup script
/// copies it into `$global:__BY_N` FIRST and removes it from the process
/// environment, so the nonce is never on the PowerShell command line (which
/// the process list shows to every same-user process) and no program the
/// shell later starts inherits it. The prompt reads it from the variable.
pub(crate) const NONCE_ENV: &str = "BAYAN_PROMPT_NONCE";

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    /// `SystemFunction036` is `RtlGenRandom`. 32 hex characters from it go
    /// into OSC 133 so a program cannot mint a prompt-end mark. It returns a
    /// one-byte BOOLEAN: typed `i32`, the `!= 0` test would also read three
    /// bytes of EAX the ABI leaves undefined (ABIMISMATCH-001).
    fn SystemFunction036(randombuffer: *mut core::ffi::c_void, randombufferlength: u32) -> u8;
}

/// A session nonce that no OSC 133 field can ever equal: payload fields are
/// split on `;`, so a value containing one never matches, and it is not
/// empty (empty means "trust every mark", the unit-test mode). Used when the
/// OS RNG fails — shell integration is then off for the pane (NEW-05).
pub(crate) const NONCE_OFF: &str = ";integration-off";

/// 32 hex characters from `RtlGenRandom`, or `NONCE_OFF` when it fails.
/// There is deliberately no time/PID fallback: a predictable nonce would let
/// output mint "trusted" prompt marks, which is worse than having none.
fn fresh_prompt_nonce() -> String {
    let mut bytes = [0u8; 16];
    nonce_hex(fill_random(&mut bytes).then_some(bytes))
}

/// Fill `buf` from the kernel. False when it refuses.
#[cfg(not(windows))]
pub(crate) fn fill_random(buf: &mut [u8]) -> bool {
    use std::io::Read;
    !buf.is_empty()
        && std::fs::File::open("/dev/urandom").is_ok_and(|mut f| f.read_exact(buf).is_ok())
}

/// Fill `buf` from `RtlGenRandom`. False when the OS RNG refuses.
#[cfg(windows)]
pub(crate) fn fill_random(buf: &mut [u8]) -> bool {
    if buf.is_empty() {
        return false;
    }
    // SAFETY: the length passed is `buf`'s own, so the write stays in bounds.
    unsafe { SystemFunction036(buf.as_mut_ptr().cast(), buf.len() as u32) != 0 }
}

fn nonce_hex(bytes: Option<[u8; 16]>) -> String {
    let Some(bytes) = bytes else {
        return NONCE_OFF.to_string();
    };
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from(b"0123456789abcdef"[(b >> 4) as usize]));
        s.push(char::from(b"0123456789abcdef"[(b & 0xf) as usize]));
    }
    s
}

/// One command block: where its prompt sits and how the command ended.
/// `abs` is GLOBAL: evicted lines + history size + cursor row at mark time —
/// stable across scrolling AND past the scrollback cap (EasyTer's dropped
/// counter, reborn; see the eviction accounting in feed_counted).
pub struct CmdMark {
    pub abs: u64,
    pub exit: Option<i32>,
    /// First row of the command's output: the row below the cursor when
    /// Enter was sent at this prompt. `None` until a command is submitted.
    pub out: Option<u64>,
    /// The command line as typed, cut at [`MARK_CMD_MAX`]. Empty until one is
    /// submitted, and when Enter was pressed on an empty line.
    pub cmd: Box<str>,
}

/// Longest command line a mark keeps, in characters. It is only ever shown on
/// one row.
const MARK_CMD_MAX: usize = 400;

impl CmdMark {
    fn at(abs: u64) -> Self {
        Self {
            abs,
            exit: None,
            out: None,
            cmd: Box::default(),
        }
    }

    /// `typed` was submitted at this prompt; its output starts on row `out`.
    fn submitted(&mut self, typed: &str, out: u64) {
        self.out = Some(out);
        self.cmd = typed.trim().chars().take(MARK_CMD_MAX).collect();
    }
}

/// The command whose output fills the top of a scrolled-back view while its
/// own line is above it. The painter keeps that line in sight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sticky {
    /// Global row of the prompt, where a click goes back to.
    pub abs: u64,
    pub cmd: Box<str>,
    pub exit: Option<i32>,
}

/// The command to keep in sight when `top` is the first row of the view.
/// `oldest` is the first row still in the scrollback: a view that starts
/// there cannot scroll further up, so nothing may cover its first row.
///
/// Claude's own screen is left alone. Its output is a conversation, and the
/// word `claude` over it would say nothing.
fn sticky_command(marks: &[CmdMark], top: u64, oldest: u64) -> Option<Sticky> {
    let above = marks.partition_point(|m| m.abs < top);
    let mark = marks[..above].last()?;
    (top > oldest
        && mark.out.is_some_and(|out| out <= top)
        && !mark.cmd.is_empty()
        && !crate::bidi::cmd_is_claude(&mark.cmd))
    .then(|| Sticky {
        abs: mark.abs,
        cmd: mark.cmd.clone(),
        exit: mark.exit,
    })
}

/// How a command ended, from its OSC 133 D exit code. A D without a code is
/// `Unknown` — reporting it as success would be a guess (BAYAN-013).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdOutcome {
    Ok,
    Failed,
    Unknown,
}

impl CmdOutcome {
    pub fn from_exit(exit: Option<i32>) -> Self {
        match exit {
            Some(0) => Self::Ok,
            Some(_) => Self::Failed,
            None => Self::Unknown,
        }
    }

    /// The toast title for this outcome.
    pub fn title(self) -> &'static str {
        match self {
            Self::Ok => crate::lang::tr("اكتمل الأمر", "Command finished"),
            Self::Failed => crate::lang::tr("فشل الأمر", "Command failed"),
            Self::Unknown => crate::lang::tr("انتهى الأمر", "Command ended"),
        }
    }
}

/// Global rows `[start, end)` of the most recent finished command's
/// output: from the row after its Enter to the row before the next
/// prompt. A prompt where Enter produced nothing (`out` at or past the
/// next prompt) is skipped, so an empty Enter does not hide the command
/// before it. `prompt` is the row of an open prompt that has no mark yet
/// (cmd's, see [`SessionMeta::unproven_prompt`]).
pub fn last_output_range(marks: &[CmdMark], prompt: Option<u64>) -> Option<(u64, u64)> {
    let ends = marks.iter().map(|m| m.abs).skip(1).chain(prompt);
    let ranges: Vec<_> = marks.iter().zip(ends).collect();
    ranges.into_iter().rev().find_map(|(mark, end)| {
        let out = mark.out?;
        (out < end).then_some((out, end))
    })
}

/// Shared shell-integration state, updated by the reader thread's scanners.
/// Lock order everywhere: term FIRST, then meta.
#[derive(Default)]
pub struct SessionMeta {
    /// idle at an interactive prompt (OSC 133 B seen, no command running)
    pub at_prompt: bool,
    /// Where an agent typed its last command, and that command.
    pub agent_typed: Option<(u64, String)>,
    /// column where prompt input begins (from OSC 133 B)
    pub prompt_col: Option<usize>,
    /// Global row of OSC 133 B; a command may wrap below this row.
    pub prompt_abs: Option<u64>,
    /// the command line currently executing ("" = idle) — feeds cmd_is_claude
    pub running_cmd: String,
    /// Where input began by a prompt mark without the nonce, as (row, column).
    /// cmd's marks never carry one. Only [`Self::unproven_cmd`] comes from it.
    pub unproven_prompt: Option<(u64, usize)>,
    /// The folder on the mark of cmd's own prompt, and the prompt's number.
    /// `None` at every other prompt and from Enter to the next one, so a
    /// shell or an ssh started in cmd is not taken for it.
    pub prompt_cwd: Option<(u64, String)>,
    pub prompts: u64,
    /// The command line typed behind such a mark, until the next mark. A hint
    /// for two things: how Claude's Arabic is drawn and copied, and whether
    /// closing the pane asks first. `running_cmd`, the prompt state and cwd
    /// trust stay as a forged mark leaves them.
    pub unproven_cmd: String,
    /// The last command entered at cmd's own prompt, until that prompt is
    /// back. The marks of a shell inside it, as at the other end of an ssh,
    /// end `unproven_cmd` and not this.
    pub cmd_runs: String,
    /// The prompt on the screen is cmd's own, whatever its folder.
    pub cmd_prompt: bool,
    /// Enter was sent at it, and it is not back yet.
    pub cmd_sent: bool,
    /// Enter was sent while a command ran: the next one may be typed already.
    pub queued: bool,
    /// See [`Session::rejoined`]. Ends at the first Enter at a prompt.
    pub rejoined: bool,
    /// Prompts shown so far, and how many when somebody asked ([`Self::work`]).
    pub prompts_drawn: u64,
    pub rejoined_at: u64,
    /// Commands entered since the window last looked, for `suggest.rs`.
    pub submitted: Vec<crate::suggest::Submitted>,
    /// One-shot cleanup once a newly launched interactive Claude is ready.
    pub clean_claude_after: Option<u64>,
    /// Commands that ended at a mark. It names the last one for the screen
    /// reader, because a resize moves the mark's row.
    pub finishes: u64,
    /// First absolute row belonging to the current inline Claude screen.
    pub claude_from_abs: Option<u64>,
    /// working directory from OSC 9;9
    /// Enter was sent at the prompt, and a trusted OSC 133 A or D has not
    /// been seen since. Set even when the cursor never moved past the prompt
    /// column, so `running_cmd` stayed empty: paste and Enter in one chunk,
    /// Home then Enter, or a command that wrapped onto the next line. While
    /// this is set, OSC 7 and OSC 9;9 are held to the nonce the same way
    /// they are while `running_cmd` is set. Cleared only by a nonce-verified
    /// 133 A or D.
    pub cmd_pending: bool,
    /// working directory from OSC 7 (`file://`) or OSC 9;9.
    /// File links resolve through `link::cwd_hook` on this field. There is
    /// no second source.
    pub cwd: Option<String>,
    /// Verified directory used at local spawn, retained for shells that do
    /// not report OSC cwd. This is not a shell-originated cwd report.
    pub initial_cwd: Option<String>,
    /// Finished commands seen at a trusted OSC 133 D. Newest last, bounded;
    /// the host is parsed from an `ssh` command line so history is per host.
    pub commands: crate::shellintel::CommandHistory,
    /// BDSM (implicit/explicit) and SCP paragraph direction for this pane.
    /// An `Arc` so a frame can snapshot it without cloning the stamp list.
    /// The reader thread uses [`Self::bidi_mut`], which copies only when a
    /// frame still holds the previous snapshot.
    pub bidi: std::sync::Arc<crate::bidi_ctl::BidiState>,
    /// This pane's reorder mode, when the user toggled it. `None` follows
    /// `bidi.mode` in the config. Kept off `bidi` so an alt-screen reset,
    /// which clears BDSM and SCP, does not forget the toggle.
    pub bidi_reorder: Option<crate::bidi_ctl::BidiReorder>,
    /// `?47` / `?1047` / `?1049` set and reset, for `bidi.mode = alt_off`
    /// only. The parser's bytes are not rewritten from this.
    pub alt_track: crate::bidi_ctl::AltScreenTrack,
    /// Half-parsed BDSM/SCP/RIS held across PTY reads.
    pub(crate) esc_filter: crate::bidi_ctl::StreamFilter,
    /// Sixel, Kitty graphics, and iTerm2 images anchored to grid cells.
    pub images: crate::images::ImageStore,
    /// A DCS / APC / OSC 1337 that has not finished arriving. Larger than
    /// the 4 KiB OSC carry, and not fed to vte.
    pub(crate) image_in: crate::images::ImageFilter,
    /// OSC 7501 records of this pane's programs.
    pub(crate) status: crate::status::Board,
    /// command blocks (OSC 133 A/D): gutter lights + prompt jumping
    pub marks: Vec<CmdMark>,
    /// history lines evicted past the scrollback cap (+ ED3-cleared lines):
    /// keeps mark positions anchored to content forever
    pub evicted: u64,
    /// when the running command was submitted — feeds the finish notification
    pub cmd_started: Option<std::time::Instant>,
    /// The same for a command typed at cmd, whose prompt anything can print.
    /// Taken by the next prompt, so a printed one says "ended" at most once
    /// for each Enter, and never with a word of the program's.
    pub unproven_started: Option<std::time::Instant>,
    /// Finished lines, for triggers and build issues.
    pub new_lines: crate::new_lines::NewLines,
    /// Wall-clock arrival time of absolute grid lines, for timestamped
    /// history export. Entries older than the scrollback are pruned.
    pub line_times: crate::line_times::LineTimes,
    /// The file this pane's output is being written to, when the user asked.
    pub log: Option<crate::pane_log::PaneLog>,
    /// User opted in (`keyboard.kitty_protocol`). Off: the parser is built
    /// with `kitty_keyboard: false`, so its stack is never touched, and a
    /// query is answered `CSI ?0u` by us. ConPTY may swallow the ESC of a
    /// CSI u sequence and turn Ctrl+C into literal text.
    pub kitty_protocol: bool,
    /// How many keyboard-mode levels we have actually pushed on this screen
    /// for sequences we recognized. Kitty's own cap is [`KITTY_STACK_CAP`].
    /// RIS (`ESC c`, the same bytes as [`SessionMeta::saw_ris`]) zeroes this
    /// and [`kitty_alt_depth`].
    pub kitty_depth: u16,
    /// The other screen's depth. 1049h/l swaps the stacks, so this swaps too.
    pub kitty_alt_depth: u16,
    /// The chunk contained RIS (ESC c). The UI clears this and forgets
    /// which pane it had told "you are focused", so a 1004 that comes
    /// back in the same read still hears CSI I. The keyboard-depth reset
    /// uses this same byte test, inside the feed, because the flag stays
    /// set until the UI reads it.
    pub saw_ris: bool,
    /// Secret mixed into OSC 133 A and D by the PowerShell prompt wrapper.
    /// Empty trusts nothing (fail-closed). A live session sets 32 hex
    /// characters at spawn, or [`NONCE_OFF`] when the random source fails.
    /// While a command is running, OSC 7 / OSC 9;9 are stored only after an
    /// A that carries this nonce. Clink's OSC 7 has no 133 and is still
    /// accepted when the pane is already idle.
    pub prompt_nonce: String,
    /// Bytes vte is holding for the open synchronized update, SCP already
    /// removed. A forced flush replays this so paragraph marks see the
    /// cursor those bytes produce, not the cursor from before BSU.
    pub(crate) sync_mirror: Vec<u8>,
    /// SCP that arrived while the update was open: offset into
    /// [`Self::sync_mirror`], then the direction.
    pub(crate) sync_bidi: Vec<(usize, crate::bidi_ctl::ParagraphDir)>,
}

impl SessionMeta {
    /// Is the running program Claude, whose Arabic arrives in visual order?
    pub fn claude_running(&self) -> bool {
        self.claude_unproven() || crate::bidi::cmd_is_claude(&self.running_cmd)
    }

    /// Keep a command for the suggestions. The window takes them at its next
    /// frame; a hidden one takes none, so the list has an end.
    fn note_submitted(&mut self, typed: &str, rest: String) {
        if !typed.trim().is_empty() && self.submitted.len() < 64 {
            self.submitted.push(crate::suggest::Submitted {
                typed: typed.to_string(),
                rest,
            });
        }
    }

    fn push_mark(&mut self, mark: CmdMark) {
        self.marks.push(mark);
        if self.marks.len() > 2000 {
            self.marks.drain(..1000); // EasyTer's trim
        }
    }

    fn claude_unproven(&self) -> bool {
        crate::bidi::cmd_is_claude(&self.unproven_cmd)
    }

    /// What closing the pane would end ("" = nothing we know of). The worst
    /// a forged mark does here is a question too many, or none.
    pub fn closing_ends(&self) -> &str {
        if self.running_cmd.is_empty() {
            &self.unproven_cmd
        } else {
            &self.running_cmd
        }
    }

    /// Does the shell run something? True for a command whose text could not
    /// be read, and in cmd until cmd's own prompt is back, whatever marks an
    /// ssh in it prints.
    ///
    /// A command typed ahead counts as running until [`Session::look_ahead`] finds
    /// that nothing does: its prompt is there, but no Enter follows it.
    pub fn work(&self) -> crate::awake::Work {
        use crate::awake::Work;
        let runs = self.cmd_pending || self.cmd_sent || !self.closing_ends().is_empty();
        if runs || self.queued {
            Work::Command
        } else if self.rejoined && self.prompts_drawn == self.rejoined_at {
            Work::Unknown
        } else if self.at_prompt || self.unproven_prompt.is_some() || !self.marks.is_empty() {
            Work::Idle
        } else {
            Work::Unknown
        }
    }

    /// Directory last reported by OSC 7 or OSC 9;9.
    ///
    /// OSC 8 hyperlink resolution joins a relative `file:line` target against
    /// this. It is the report as accepted, not a promise the directory still
    /// exists — [`Self::spawn_cwd`] is what a new tab or split uses.
    pub fn reported_cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }

    /// Copy-on-write for the reader thread. A frame holding the previous
    /// `Arc` keeps its snapshot; the next mutation does not rewrite it.
    pub(crate) fn bidi_mut(&mut self) -> &mut crate::bidi_ctl::BidiState {
        std::sync::Arc::make_mut(&mut self.bidi)
    }

    /// Reported directory, if it is a local drive path and it exists right
    /// now. [`accept_local_cwd`] runs before any probe, and [`usable_spawn_dir`]
    /// rejects a remote drive or a reparse point before `is_dir`. A missing
    /// directory falls through to the launcher directory.
    pub fn spawn_cwd(&self) -> Option<String> {
        self.cwds().into_iter().find(|p| usable_spawn_dir(p))
    }

    /// What [`Self::spawn_cwd`] chooses from, best first, before any probe.
    pub fn cwds(&self) -> Vec<String> {
        self.reported_cwd()
            .into_iter()
            .chain(self.initial_cwd.as_deref())
            .filter_map(accept_local_cwd)
            .collect()
    }

    /// Replace this pane's image budget. Used by tests that share one
    /// session cap across two panes, and at spawn.
    pub fn share_image_budget(&mut self, budget: Arc<crate::images::ImageBudget>) {
        self.image_in.set_limits(budget.limits());
        self.images.attach(budget);
    }

    /// A config reload's image caps. Placements already on the grid stay.
    /// The next Sixel or Kitty image is charged against `limits`, including
    /// the shared session budget.
    pub fn apply_image_limits(&mut self, limits: crate::images::ImageLimits) {
        self.image_in.set_limits(limits);
        self.images.apply_limits(limits);
    }

    #[cfg(test)]
    pub fn set_image_limits(&mut self, limits: crate::images::ImageLimits) {
        self.share_image_budget(Arc::new(crate::images::ImageBudget::new(limits)));
    }
}

/// kitty itself refuses to grow the keyboard-mode stack past 16. Recognized
/// pushes past this are dropped. Sequences the scanner does not recognize
/// still reach the parser; the crate patch makes those evict from the
/// keyboard stack instead of panicking.
const KITTY_STACK_CAP: u16 = 16;

/// Events one PTY chunk produced, delivered to the UI thread by the reader.
#[derive(Default)]
pub(crate) struct ChunkEvents {
    pub clean_claude: bool,
    pub clipboard: Option<String>,
    pub cwd: Option<String>,
    /// a LONG command just ended — worth a notification if unfocused
    pub finished: Option<CmdOutcome>,
    /// Replies alacritty did not emit. With the kitty protocol off the
    /// parser's `kitty_keyboard` flag is false, so `CSI ? u` is answered
    /// here with `CSI ?0u` and the reader writes it to the PTY.
    pub pty_replies: Vec<String>,
    /// the program asked for a desktop notification (title, body): OSC 9,
    /// OSC 777 or OSC 99 — what Claude Code, ntfy, zellij and friends emit
    pub notify: Option<(String, String)>,
    /// OSC 9;4 progress: Some(None) clears, Some(Some(p)) sets
    pub progress: Option<Option<Progress>>,
    /// OSC 7501: what the pane's program says it is doing, when that changed.
    pub status: Option<Option<crate::status::Summary>>,
    /// OSC 7501 support queries to answer.
    pub status_queries: usize,
}

/// ConEmu's OSC 9;4 progress report, as Windows Terminal, Ghostty, WezTerm
/// and Konsole read it — and as Claude Code emits it while it works
/// (`terminalProgressBarEnabled`). The tab bar and the cockpit draw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub state: ProgressState,
    /// 0..=100; meaningful for Normal, Error and Paused
    pub percent: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressState {
    Normal,
    Error,
    Indeterminate,
    Paused,
}

/// Parse an OSC 9;4 payload ("st;pr" after the "4;"): st 0 clears, 1 normal
/// (pr%), 2 error, 3 indeterminate, 4 paused. Unknown states are ignored
/// rather than drawn as something they are not.
fn parse_progress(payload: &[u8]) -> Option<Option<Progress>> {
    let s = std::str::from_utf8(payload).ok()?;
    let mut it = s.split(';');
    let st: u8 = it.next()?.trim().parse().ok()?;
    let pr: u8 = it
        .next()
        .and_then(|p| p.trim().parse().ok())
        .unwrap_or(0)
        .min(100);
    Some(match st {
        0 => None,
        1 => Some(Progress {
            state: ProgressState::Normal,
            percent: pr,
        }),
        2 => Some(Progress {
            state: ProgressState::Error,
            percent: pr,
        }),
        3 => Some(Progress {
            state: ProgressState::Indeterminate,
            percent: 0,
        }),
        4 => Some(Progress {
            state: ProgressState::Paused,
            percent: pr,
        }),
        _ => return None,
    })
}

/// The LAST OSC 9;4 in a chunk (a burst of progress updates collapses to
/// its final value — nobody needs the intermediate ones drawn).
fn scan_progress(data: &[u8]) -> Option<Option<Progress>> {
    let payload = last_osc_payload(data, b"\x1b]9;4;")?;
    parse_progress(payload)
}

/// Longest program-supplied toast title / body Bayan will show, in chars.
/// The balloon itself truncates at 63 / 255 UTF-16 units; these caps keep a
/// flood of text from being the whole notification.
pub(crate) const NOTIFY_TITLE_MAX: usize = 48;
pub(crate) const NOTIFY_BODY_MAX: usize = 200;

/// Text a program asked to put in a toast, made display-safe: lossy UTF-8,
/// every control / bidi / zero-width character (`link::is_forbidden`)
/// replaced by a space, runs of whitespace collapsed, trimmed, and capped
/// at `max` chars (with an ellipsis when cut).
pub(crate) fn notify_text(b: &[u8], max: usize) -> String {
    let raw = String::from_utf8_lossy(b);
    let cleaned: String = raw
        .chars()
        // the full set: a toast is not a path, so no joiner exception (R-06)
        .map(|c| if crate::link::is_forbidden(c) { ' ' } else { c })
        .collect();
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= max {
        joined
    } else {
        let mut cut: String = joined.chars().take(max.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

/// Desktop-notification requests, three dialects, last one in the chunk wins:
/// - OSC 9;<message> — iTerm2 / ConEmu (digit-prefixed ConEmu subcommands
///   like 9;4; and 9;9; are NOT messages)
/// - OSC 777;notify;<title>;<body> — rxvt-unicode, what Ghostty and WezTerm speak
/// - OSC 99;<meta>;<payload> — kitty: `p=title`/`p=body` in the metadata
///
/// Only TERMINATED sequences (BEL or ESC \) count, the same rule as OSC 52
/// and the cwd reports: a split marker is carried to the next read by
/// `incomplete_tail_start`, so a missing terminator means garbage, not a
/// notification. The returned (title, body) is program text, already passed
/// through `notify_text`; the caller decides whether it may be shown at all
/// (`osc_notify`) and puts it under Bayan's own fixed title.
fn scan_notify(data: &[u8]) -> Option<(String, String)> {
    let mut best: Option<(usize, (String, String))> = None;
    let mut consider = |pos: usize, n: (String, String)| {
        if best.as_ref().is_none_or(|(p, _)| pos > *p) {
            best = Some((pos, n));
        }
    };
    let title = |b: &[u8]| notify_text(b, NOTIFY_TITLE_MAX);
    let body = |b: &[u8]| notify_text(b, NOTIFY_BODY_MAX);
    // OSC 9;<message>
    let mut i = 0;
    while let Some(rel) = find(&data[i..], b"\x1b]9;") {
        let s = i + rel + 4;
        let Some((e, next)) = osc_terminated_end(data, s) else {
            i = s;
            continue;
        };
        let payload = &data[s..e];
        // ConEmu subcommand (9;4;progress, 9;9;cwd, 9;12;...): not a message
        let is_subcommand = payload
            .iter()
            .position(|&b| b == b';')
            .is_some_and(|k| k > 0 && payload[..k].iter().all(u8::is_ascii_digit));
        if !is_subcommand {
            let msg = body(payload);
            if !msg.is_empty() {
                consider(s, (String::new(), msg));
            }
        }
        i = next;
    }
    // OSC 777;notify;title;body
    let mut i = 0;
    while let Some(rel) = find(&data[i..], b"\x1b]777;notify;") {
        let s = i + rel + 13;
        let Some((e, next)) = osc_terminated_end(data, s) else {
            i = s;
            continue;
        };
        let payload = &data[s..e];
        let (t, b) = match payload.iter().position(|&b| b == b';') {
            Some(k) => (title(&payload[..k]), body(&payload[k + 1..])),
            None => (String::new(), body(payload)),
        };
        if !t.is_empty() || !b.is_empty() {
            consider(s, (t, b));
        }
        i = next;
    }
    // OSC 99;<k=v:k=v>;<payload>
    let mut i = 0;
    while let Some(rel) = find(&data[i..], b"\x1b]99;") {
        let s = i + rel + 5;
        let Some((e, next)) = osc_terminated_end(data, s) else {
            i = s;
            continue;
        };
        let payload = &data[s..e];
        if let Some(k) = payload.iter().position(|&b| b == b';') {
            let meta = String::from_utf8_lossy(&payload[..k]);
            let is_title = meta.split(':').any(|kv| kv == "p=title");
            let text = &payload[k + 1..];
            let n = if is_title {
                (title(text), String::new())
            } else {
                (String::new(), body(text))
            };
            if !n.0.is_empty() || !n.1.is_empty() {
                consider(s, n);
            }
        }
        i = next;
    }
    best.map(|(_, n)| n)
}

/// End of a TERMINATED OSC payload that starts at `s`, and the index just
/// past its terminator. BEL ends it; so does ESC \ (ST). An ESC that is not
/// ST, or the end of the data, means the sequence is not terminated: None.
pub(crate) fn osc_terminated_end(data: &[u8], s: usize) -> Option<(usize, usize)> {
    let p = data[s..].iter().position(|&b| b == 0x07 || b == 0x1b)?;
    let e = s + p;
    match data[e] {
        0x07 => Some((e, e + 1)),
        _ if data.get(e + 1) == Some(&b'\\') => Some((e, e + 2)),
        _ => None,
    }
}

/// Jumps between occurrences of the needle's first byte (an ESC for every
/// OSC prefix) instead of comparing a window at each position, which cost
/// SGR-heavy output most: ESC there is every few bytes.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    let mut i = 0;
    while let Some(p) = memchr::memchr(first, hay.get(i..)?) {
        let s = i + p;
        if hay[s + 1..].starts_with(rest) {
            return Some(s);
        }
        i = s + 1;
    }
    None
}

/// Commands shorter than this end silently (EasyTer's threshold).
const NOTIFY_AFTER: std::time::Duration = std::time::Duration::from_secs(6);

/// Where an incomplete trailing escape sequence starts (carried to the next
/// read so scanners never see a split marker), or data.len() if none.
/// EasyTer's INCOMPLETE_TAIL_RE + MAX_CARRY semantics, byte-scan edition.
pub(crate) fn incomplete_tail_start(data: &[u8]) -> usize {
    let len = data.len();
    let start = len.saturating_sub(MAX_CARRY);
    let Some(rel) = data[start..].iter().rposition(|&b| b == 0x1b) else {
        return len;
    };
    let i = start + rel;
    let rest = &data[i + 1..];
    match rest.first() {
        // bare ESC at the end: may be half of an OSC's ESC-\ terminator —
        // if an unterminated OSC opener precedes it, carry from the opener
        None => osc_opener_before(data, i).unwrap_or(i),
        Some(b'[') => {
            if rest[1..]
                .iter()
                .all(|b| matches!(b, b'0'..=b'9' | b';' | b'?' | b'<' | b'>' | b'='))
            {
                i
            } else {
                len
            }
        }
        Some(b']') => {
            if rest.contains(&0x07) {
                len // BEL present: the OSC is complete
            } else {
                i
            }
        }
        _ => len,
    }
}

fn osc_opener_before(data: &[u8], esc: usize) -> Option<usize> {
    let start = esc.saturating_sub(MAX_CARRY);
    let rel = data[start..esc].iter().rposition(|&b| b == 0x1b)?;
    let j = start + rel;
    if data.get(j + 1) == Some(&b']') && !data[j..esc].contains(&0x07) {
        Some(j)
    } else {
        None
    }
}

/// How the B mark of the prompt `shellint::cmd_setup` makes begins.
const CMD_PROMPT: &[u8] = b"\x1b]133;B;cwd=";

/// The folder on that mark.
fn cmd_prompt_folder(mark: &[u8]) -> Option<String> {
    let rest = mark.strip_prefix(CMD_PROMPT)?;
    let path = rest
        .strip_suffix(b"\x1b\\")
        .or_else(|| rest.strip_suffix(b"\x07"))?;
    accept_local_cwd(std::str::from_utf8(path).ok()?)
}

/// OSC 133 markers in a chunk: (start, end, kind, exit code for D marks,
/// whether the payload carries the session nonce).
/// The carry logic above guarantees whole sequences.
fn find_osc133(data: &[u8], nonce: &str) -> Vec<(usize, usize, u8, Option<i32>, bool)> {
    const P: &[u8] = b"\x1b]133;";
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(at) = crate::esc::find_esc(data, i) {
        i = at;
        if i + P.len() >= data.len() {
            break;
        }
        if &data[i..i + P.len()] == P {
            let kind = data[i + P.len()];
            // An ESC that is not ST ends the OSC unterminated, as in vte: the
            // bytes after it are output, so skip this mark rather than span them.
            if let Some((j, e)) = osc_terminated_end(data, i + P.len()) {
                let payload = &data[i + P.len()..j];
                let trusted = osc133_trusted(payload, nonce);
                // "D;<code>" carries the exit status. A nonce field after
                // the code is not part of the number. The payload can be
                // empty (`133;` then the terminator), so skip the kind
                // byte with `get`: a bare slice would start past `j`.
                let exit = payload
                    .get(1..)
                    .unwrap_or_default()
                    .strip_prefix(b";")
                    .and_then(|p| std::str::from_utf8(p).ok())
                    .and_then(|p| p.split(';').next())
                    .and_then(|p| p.parse().ok());
                out.push((i, e, kind, exit, trusted));
                i = e;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Decoded OSC 52 backstop. One scan cannot actually deliver this much.
///
/// The reader pulls [`PTY_READ`] (64 KiB). [`incomplete_tail_start`] only
/// carries an OSC whose ESC still sits in the last [`MAX_CARRY`] (4 KiB)
/// bytes, so a *terminated* sequence has to fit in one scan buffer. For the
/// shortest opener `\x1b]52;c;` (7) plus a BEL (1), that is 49146 bytes on
/// one read (~48 KiB) and 52218 bytes when that opener is still inside the
/// carry (~51 KiB). This 64 KiB constant is only the ceiling `scan_osc52`
/// enforces once the bytes are already in one buffer.
pub(crate) const OSC52_MAX_BYTES: usize = 64 * 1024;

/// Decoded bytes a terminated `OSC 52 ; c ; … BEL` can occupy in a scan of
/// `scan_len` bytes. The selection field `c` is the shortest one; a longer
/// field leaves even less room. Test-only: the reader never calls it.
#[cfg(test)]
fn osc52_transport_room(scan_len: usize) -> usize {
    const WRAP: usize = 7 + 1; // ESC ] 5 2 ; c ;  + BEL
    (scan_len.saturating_sub(WRAP) / 4) * 3
}

/// Payload of the LAST *terminated* occurrence of an OSC prefix.
///
/// BEL (`0x07`) or ST (`ESC \`) is required. An ESC that merely starts the
/// next sequence does not count: a program must not finish an OSC by running
/// out of the carry window or by bumping into the following CSI. An earlier
/// terminated sequence still wins when a later one is left open.
fn last_osc_payload<'a>(data: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    let mut found = None;
    let mut i = 0;
    while let Some(rel) = find(&data[i..], prefix) {
        let s = i + rel + prefix.len();
        // Unterminated: step past this opener and keep the previous hit.
        i = match osc_terminated_end(data, s) {
            Some((e, next)) => {
                found = Some(&data[s..e]);
                next
            }
            None => s,
        };
    }
    found
}

/// OSC 52: a program asked to set the clipboard.
///
/// Write-only. A query (`?`) returns `None` here. The parser may still
/// emit `ClipboardLoad`; [`EventProxy`] forwards that and
/// the UI requires consent before reading. The reader never replies. The caller still
/// has to pass [`allow_osc52_write`] for a copy: this function only parses.
fn scan_osc52(data: &[u8]) -> Option<String> {
    let payload = last_osc_payload(data, b"\x1b]52;")?;
    // skip the selection field ("c;", "p;", ...)
    let b64 = &payload[payload.iter().position(|&b| b == b';')? + 1..];
    let encoded = std::str::from_utf8(b64).ok()?.trim();
    // '?' is the clipboard query. Do not decode it, and do not answer it.
    if encoded.is_empty() || encoded.starts_with('?') {
        return None;
    }
    // 4 output chars per 3 input bytes, plus padding. Reject before decode.
    let max_encoded = OSC52_MAX_BYTES.div_ceil(3) * 4;
    if encoded.len() > max_encoded {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    if bytes.is_empty() || bytes.len() > OSC52_MAX_BYTES {
        return None;
    }
    let txt = String::from_utf8_lossy(&bytes).into_owned();
    (!txt.is_empty()).then_some(txt)
}

/// Whether an OSC 52 payload may replace the OS clipboard.
///
/// All three must hold: the user set `osc52` to `"copy"`, the window is
/// focused, and the sequence came from the focused pane of the active tab.
/// A background tab or an unfocused split must not win the clipboard.
/// There is no flag here that allows a read.
pub fn allow_osc52_write(
    copy_enabled: bool,
    window_focused: bool,
    from_focused_pane: bool,
) -> bool {
    copy_enabled && window_focused && from_focused_pane
}

pub fn allow_osc52_read(enabled: bool, window_focused: bool, pane_focused: bool) -> bool {
    enabled && window_focused && pane_focused
}

/// Called only after a fresh, explicit approval. Never type clipboard text
/// as shell input: it is an encoded OSC reply to this pane alone.
pub fn approved_clipboard_reply(text: &str) -> Option<String> {
    use base64::Engine;
    (text.len() <= OSC52_MAX_BYTES).then(|| {
        format!(
            "\x1b]52;c;{}\x07",
            base64::engine::general_purpose::STANDARD.encode(text)
        )
    })
}

/// Use a widely installed terminfo entry rather than a Bayan-only name
/// that a remote machine would need to install before it can draw a TUI.
fn terminal_environment(cmd: &mut CommandBuilder) {
    cmd.env("TERM", "xterm-256color");
    cmd.env("TERM_PROGRAM", "Bayan");
    cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
    cmd.env("COLORTERM", "truecolor");
}

/// Filter the actual builder (including HKCU-imported entries), before
/// adding this pane's generated integration environment. Ordinary windows
/// keep their exact environment. This is not a PATH/completion policy.
pub(crate) fn sanitize_elevated_environment(cmd: &mut CommandBuilder, elevated: bool) {
    if !elevated {
        return;
    }
    let remove: Vec<_> = cmd
        .env_keys()
        .filter(|name| {
            let name = name.to_string_lossy().to_ascii_uppercase();
            matches!(
                name.as_str(),
                "BASH_ENV"
                    | "ENV"
                    | "PROMPT_COMMAND"
                    | "PS0"
                    | "PS1"
                    | "PS2"
                    | "PS3"
                    | "PS4"
                    | "SHELLOPTS"
                    | "BASHOPTS"
                    | "CDPATH"
                    | "GLOBIGNORE"
                    | "IFS"
                    | "INPUTRC"
                    | "HISTFILE"
                    | "POSIXLY_CORRECT"
                    | "BASH_XTRACEFD"
                    | "CYGWIN"
                    | "MSYS"
                    | "MSYSTEM"
                    | "MSYSTEM_CARCH"
                    | "MSYSTEM_CHOST"
                    | "MSYSTEM_PREFIX"
                    | "MINGW_PREFIX"
                    | "DOTNET_STARTUP_HOOKS"
                    | "DOTNET_ADDITIONAL_DEPS"
                    | "DOTNET_SHARED_STORE"
                    | "CORECLR_ENABLE_PROFILING"
                    | "CORECLR_PROFILER"
                    | "CORECLR_PROFILER_PATH"
                    | "COR_ENABLE_PROFILING"
                    | "COR_PROFILER"
                    | "COR_PROFILER_PATH"
            ) || ["BASH_FUNC_", "BAYAN_", "__BAYAN_", "LD_", "DYLD_", "MSYS2_"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        })
        .map(std::ffi::OsStr::to_os_string)
        .collect();
    for name in remove {
        cmd.env_remove(name);
    }
    cmd.env("INPUTRC", "/dev/null");
    cmd.env("HISTFILE", "/dev/null");
}

/// Longest cwd we will store or start a process in. Real Windows paths fit;
/// a multi-kilobyte string in `session.json` is not a directory.
const MAX_CWD_CHARS: usize = 4096;

/// A working directory that is safe to probe and to persist.
///
/// Returns a normalized drive-letter path (`C:\…`), or `None`. UNC
/// (`\\server\share`, `//server/share`), device and extended paths
/// (`\\?\`, `\\.\`, including `\\?\UNC\…`), the NT prefix `\??\`, a comma
/// or a quote, a `\\` or `//` anywhere, `..` that climbs past the drive,
/// DOS device names, alternate data streams, and bidi controls are rejected
/// here, **before** any `exists` / `is_dir` / `canonicalize` call — on
/// Windows those open SMB and can leak NTLM. `.` and a `..` that stays on
/// the drive are collapsed (`C:\a\..\b` becomes `C:\b`). OSC 7 parses the
/// URL and then calls this; do not grow a second checker.
pub fn accept_local_cwd(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.chars().count() > MAX_CWD_CHARS {
        return None;
    }
    // NEW-06: the link path's predicate (in its path form, which keeps the
    // Persian joiners), so a cwd and the tab title made from it cannot carry
    // a zero-width space, line separator, BOM or tag character.
    if s.chars().any(crate::link::is_forbidden_in_path) {
        return None;
    }
    // A comma or a quote breaks out of `explorer /select,"<path>"`.
    if s.contains(',') || s.contains('"') {
        return None;
    }
    if unc_or_device(s) {
        return None;
    }
    let mut norm: String = s.chars().map(|c| if c == '/' { '\\' } else { c }).collect();
    // Keep the drive root (`C:\`). A trailing slash on anything longer is
    // noise, and on cmd it can also escape a closing quote.
    if norm.len() > 3 {
        while norm.ends_with('\\') {
            norm.pop();
        }
    }
    if unc_or_device(&norm) || norm.contains("\\\\") {
        return None;
    }
    let mut chars = norm.chars();
    let drive = chars.next()?;
    if !drive.is_ascii_alphabetic() || chars.next() != Some(':') {
        return None;
    }
    if chars.next() != Some('\\') {
        return None;
    }
    // The drive letter's colon is the only one allowed. A later colon is
    // an alternate data stream (`a.txt:evil.exe`, `evil.exe::$DATA`).
    if norm.len() > 2 && norm[2..].contains(':') {
        return None;
    }
    let rest = if norm.len() <= 3 { "" } else { &norm[3..] };
    let mut stack: Vec<&str> = Vec::new();
    if !rest.is_empty() {
        for comp in rest.split('\\') {
            if comp.is_empty() {
                return None;
            }
            // A device component is rejected even when a later `..` would
            // have popped it (`C:\CON\..\Users`).
            if reserved_dos_name(comp) {
                return None;
            }
            if comp == "." {
                continue;
            }
            if comp == ".." {
                if stack.is_empty() {
                    return None;
                }
                stack.pop();
                continue;
            }
            stack.push(comp);
        }
    }
    let mut out = String::new();
    out.push(drive);
    out.push(':');
    out.push('\\');
    if !stack.is_empty() {
        out.push_str(&stack.join("\\"));
    }
    if out.chars().count() > MAX_CWD_CHARS || unc_or_device(&out) || out.contains("\\\\") {
        return None;
    }
    Some(out)
}

fn reserved_dos_name(component: &str) -> bool {
    // Windows strips spaces before the device check, so `CON .txt` is `CON`.
    let collapsed: String = component.chars().filter(|c| *c != ' ').collect();
    let trimmed = collapsed.trim_end_matches('.');
    if trimmed.is_empty() {
        return false;
    }
    let base = trimmed.split('.').next().unwrap_or(trimmed);
    let upper = base.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return true;
    }
    let rest = upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"));
    let Some(rest) = rest else {
        return false;
    };
    let mut chars = rest.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => dos_device_digit(c),
        _ => false,
    }
}

/// ASCII `0`–`9`, plus the superscript digits Windows folds into that slot
/// (`⁰¹²³⁴⁵⁶⁷⁸⁹`, with ¹²³ in the Latin-1 block).
fn dos_device_digit(c: char) -> bool {
    matches!(
        c,
        '0'..='9'
            | '\u{2070}'
            | '\u{00B9}'
            | '\u{00B2}'
            | '\u{00B3}'
            | '\u{2074}'
            | '\u{2075}'
            | '\u{2076}'
            | '\u{2077}'
            | '\u{2078}'
            | '\u{2079}'
    )
}

/// Spawn-time probe. [`accept_local_cwd`] has already rejected UNC.
/// [`crate::localpath::walk_live`] then refuses a mapped remote drive and
/// any component that is, or links to, something off the local drives,
/// without following a link to find out; only then does `is_dir` open it.
/// A junction in a parent (`C:\proj` → `\\server\share`) is caught too,
/// which a check of the last component alone did not do.
pub(crate) fn usable_spawn_dir(path: &str) -> bool {
    crate::localpath::walk_live(path) == crate::localpath::Walk::Local
        && crate::osc7::directory_exists(path)
}

/// `\\…` (UNC, `\\?\`, `\\.\`) or `\??\…`. Slashes are normalized first so
/// `//server/share` and `//?/UNC/…` take the same path as their backslash form.
/// File links call this on the path they are about to open — the same gate
/// as [`accept_local_cwd`], not a second copy of the rules.
pub(crate) fn unc_or_device(s: &str) -> bool {
    let norm: String = s.chars().map(|c| if c == '/' { '\\' } else { c }).collect();
    let lower = norm.to_ascii_lowercase();
    lower.starts_with("\\\\") || lower.starts_with("\\??\\")
}

/// OSC 9;9: working-directory report (quoted or bare Windows path).
/// Unusable paths are dropped, not stored — see [`accept_local_cwd`].
fn scan_cwd(data: &[u8]) -> Option<String> {
    let payload = last_osc_payload(data, b"\x1b]9;9;")?;
    let s = String::from_utf8_lossy(payload);
    let s = s.trim().trim_matches('"').trim();
    accept_local_cwd(s)
}

struct OscAt<'a> {
    number: &'a [u8],
    payload: &'a [u8],
    /// Index just past BEL or ST.
    end: usize,
}

/// One BEL/ST-terminated OSC that starts at `i` (`ESC ]`).
///
/// The payload is only this sequence. A later OSC in the same slice is a
/// separate call, so an untrusted report cannot be read back through a
/// "last match in the suffix" scan.
fn osc_at(data: &[u8], i: usize) -> Option<OscAt<'_>> {
    if data.get(i + 1) != Some(&b']') {
        return None;
    }
    let mut j = i + 2;
    while data.get(j) == Some(&b' ') {
        j += 1;
    }
    let num_start = j;
    while matches!(data.get(j), Some(b'0'..=b'9')) {
        j += 1;
    }
    if j == num_start {
        return None;
    }
    let number = &data[num_start..j];
    while data.get(j) == Some(&b' ') {
        j += 1;
    }
    if data.get(j) != Some(&b';') {
        return None;
    }
    let (e, end) = osc_terminated_end(data, j + 1)?;
    Some(OscAt {
        number,
        payload: &data[j + 1..e],
        end,
    })
}

fn cwd_from_osc7(payload: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(payload).ok()?;
    crate::osc7::parse_osc7(text, crate::osc7::cached_local_names())
}

/// `A`, `B` or `D` whose `;`-separated fields contain `nonce`.
///
/// An empty nonce trusts nothing. A live session's nonce is 32 hex
/// characters from [`fresh_prompt_nonce`], or [`NONCE_OFF`] when that
/// fails — never empty — but an empty string used to mean "trust every
/// mark", which is fail-open if a pane is ever left without one.
fn osc133_trusted(payload: &[u8], nonce: &str) -> bool {
    if nonce.is_empty() {
        return false;
    }
    let Some(&kind) = payload.first() else {
        return false;
    };
    if !matches!(kind, b'A' | b'B' | b'D') {
        return false;
    }
    let Ok(text) = std::str::from_utf8(payload) else {
        return false;
    };
    text.split(';').any(|field| field == nonce)
}

/// The last OSC 7 or OSC 9;9 in `data` that is allowed to change the cwd.
///
/// `running` and `alt` are the pane state at the start of the slice.
/// `running` is also true when Enter was sent at the prompt and no trusted
/// 133 A/D has cleared `cmd_pending` yet, even if the command text was not
/// captured. The prompt wrapper emits OSC 133 D, then A, then 9;9, then 7,
/// in one read. A trusted A or D clears `running` for reports that follow
/// them in this slice. With a session nonce, only an A that carries it arms
/// the report: a spoofed `133;D` leaves the command running and does not
/// authorize the OSC 7 after it. An empty nonce arms nothing, including
/// while a command is running. A pane that is already idle stays armed,
/// which is how clink's OSC 7 — no 133 at all — still updates the directory. A
/// `?1049` / `?47` /
/// `?1047` updates `alt` for reports after that CSI. RIS (`ESC c`) leaves
/// the alt screen.
///
/// An untrusted or rejected report does not replace `best`. The later of
/// two trusted reports wins.
fn trusted_cwd(data: &[u8], running: bool, alt: bool, nonce: &str) -> Option<String> {
    let mut running = running;
    let mut alt = alt;
    let mut armed = !running;
    let mut best: Option<String> = None;
    let mut i = 0;
    loop {
        i = crate::esc::next_live(data, i);
        if i >= data.len() {
            break;
        }
        if data.get(i + 1) == Some(&b'c') {
            alt = false;
            i += 2;
            continue;
        }
        if data.get(i + 1) == Some(&b'[') {
            if let Some((next, is_alt)) = scan_csi_alt(data, i) {
                if is_alt {
                    // h enters, l leaves. `scan_csi_alt` only says "this CSI
                    // is one of the three"; the final byte is the direction.
                    alt = data.get(next - 1) == Some(&b'h');
                }
                i = next;
                continue;
            }
        }
        if let Some(osc) = osc_at(data, i) {
            if !running && !alt && armed {
                let cwd = if osc.number == b"7" {
                    cwd_from_osc7(osc.payload)
                } else if osc.number == b"9" {
                    // The slice is this one sequence, so the "last 9;9" scan
                    // cannot see a later report.
                    scan_cwd(&data[i..osc.end])
                } else {
                    None
                };
                if let Some(cwd) = cwd {
                    best = Some(cwd);
                }
            }
            // A or D only: B carries the nonce too (NEW-02), but it is not
            // a command boundary
            if osc.number == b"133"
                && matches!(osc.payload.first(), Some(b'A' | b'D'))
                && osc133_trusted(osc.payload, nonce)
            {
                running = false;
                if osc.payload.first() == Some(&b'A') {
                    armed = true;
                }
            }
            i = osc.end;
            continue;
        }
        i += 1;
    }
    best
}

/// Whether Claude's rows are being restored on their own, for the readers.
/// 0 until the window says otherwise: automatic, with the BiDi mode on.
static CLAUDE_FOLLOW_OFF: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
const FOLLOW_MANUAL: u8 = 1;
const FOLLOW_NO_BIDI: u8 = 2;
/// The manual switch is on: every row is shown restored.
const FOLLOW_ALL: u8 = 4;
/// The configured mode leaves the alternate screen alone ([`shown_as_sent`]).
const FOLLOW_ALT_OFF: u8 = 8;

/// The window's side of [`settle_claude`]: Claude mode follows the running
/// program (not the manual switch), and the configured BiDi mode.
pub(crate) fn set_claude_follow(auto: bool, manual: bool, mode: crate::bidi_ctl::BidiReorder) {
    let mut off = 0;
    if !auto {
        off |= FOLLOW_MANUAL;
        if manual {
            off |= FOLLOW_ALL;
        }
    }
    if mode == crate::bidi_ctl::BidiReorder::Off {
        off |= FOLLOW_NO_BIDI;
    }
    if mode == crate::bidi_ctl::BidiReorder::AltOff {
        off |= FOLLOW_ALT_OFF;
    }
    CLAUDE_FOLLOW_OFF.store(off, Ordering::Relaxed);
}

/// Whether the rows are shown in the order they came in, as explicit BDSM and
/// the BiDi modes `off` and `alt_off` ask for. Text that a program ordered
/// itself it has also joined itself, letter by letter.
fn shown_as_sent(meta: &SessionMeta, alt: bool) -> bool {
    use crate::bidi_ctl::BidiReorder;
    let off = CLAUDE_FOLLOW_OFF.load(Ordering::Relaxed);
    let configured = match off {
        _ if off & FOLLOW_NO_BIDI != 0 => BidiReorder::Off,
        _ if off & FOLLOW_ALT_OFF != 0 => BidiReorder::AltOff,
        _ => BidiReorder::Full,
    };
    let mode = meta.bidi_reorder.unwrap_or(configured);
    !mode.allows(alt, meta.bidi.reorders(true))
}

/// `pane` is the pane's own BiDi mode, which wins over the configured one.
fn restores_on_its_own(off: u8, pane: Option<crate::bidi_ctl::BidiReorder>) -> bool {
    let bidi_off = match pane {
        Some(mode) => mode == crate::bidi_ctl::BidiReorder::Off,
        None => off & FOLLOW_NO_BIDI != 0,
    };
    off & FOLLOW_MANUAL == 0 && !bidi_off
}

/// The absolute line from which the pane's log turns rows into logical order:
/// the rows the window shows restored, and no others.
fn logged_claude(meta: &SessionMeta) -> Option<u64> {
    logged_claude_from(CLAUDE_FOLLOW_OFF.load(Ordering::Relaxed), meta)
}

fn logged_claude_from(off: u8, meta: &SessionMeta) -> Option<u64> {
    if restores_on_its_own(off, meta.bidi_reorder) {
        return meta.claude_from_abs;
    }
    // the same question with the manual switch left out: is BiDi on?
    (off & FOLLOW_ALL != 0 && restores_on_its_own(off & !FOLLOW_MANUAL, meta.bidi_reorder))
        .then_some(0)
}

/// Claude is about to stop being the running program (an OSC 133 A or D that
/// [`handle_osc133`] will accept as its end): put the rows it drew into
/// logical order while we still know which they are.
///
/// Only rows the painter was restoring. With the manual switch, or with BiDi
/// off, the rows were shown as they are and stay so.
fn settle_claude<T: EventListener>(t: &mut Term<T>, meta: &SessionMeta, kind: u8, trusted: bool) {
    let ends = matches!(kind, b'A' | b'D') && (trusted || meta.claude_unproven());
    if !ends || !meta.claude_running() || t.mode().contains(TermMode::ALT_SCREEN) {
        return;
    }
    let Some(start) = meta.claude_from_abs else {
        return;
    };
    if !restores_on_its_own(CLAUDE_FOLLOW_OFF.load(Ordering::Relaxed), meta.bidi_reorder) {
        return;
    }
    let first = start as i64 - meta.evicted as i64 - t.grid().history_size() as i64;
    let first = first.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    // the prompt is about to be drawn on the cursor's row
    let end = t.grid().cursor.point.line;
    crate::claude_rows::settle(t, alacritty_terminal::index::Line(first), end);
}

fn handle_osc133<T: EventListener>(
    t: &Term<T>,
    meta: &mut SessionMeta,
    kind: u8,
    exit: Option<i32>,
    trusted: bool,
    ev: &mut ChunkEvents,
) {
    if matches!(kind, b'A' | b'D') {
        // Prompt start (A) or command finished (D). A BDSM/SCP from the
        // command that just ended must not survive onto this line, even when
        // the mark is spoofed: `cat` of a file that contains CSI 8 l must not
        // leave the pane in explicit mode. Only a trusted mark (one that
        // carries the session nonce; an empty nonce trusts nothing) clears
        // the command; an untrusted one leaves `running_cmd`, so the OSC 7
        // that a spoofed mark tries to authorize stays ignored.
        meta.bidi_mut().reset();
        meta.unproven_prompt = None;
        if meta.claude_unproven() {
            meta.claude_from_abs = None;
        }
        meta.unproven_cmd.clear();
        if !trusted {
            return;
        }
        // A trusted D is the only place the command line and its exit code
        // meet. Record it before clearing: the per-host history is read from
        // this log, and `ssh user@host` stamps the record with that host.
        if kind == b'D' && !meta.running_cmd.is_empty() {
            let command = meta.running_cmd.clone();
            let cwd = meta.cwd.clone();
            meta.commands.push(&command, cwd.as_deref(), exit);
        }
        meta.running_cmd.clear();
        meta.clean_claude_after = None;
        meta.cmd_pending = false;
        // Nothing is running, so any OSC 9;4 bar still showing is stale — a
        // program killed with Ctrl+C never gets to send its own 9;4;0. An
        // explicit report in this same chunk wins, so a prompt followed by
        // fresh progress is kept.
        if ev.progress.is_none() {
            ev.progress = Some(None);
        }
        meta.claude_from_abs = None;
    }
    match kind {
        b'A' => {
            // a new prompt starts on the cursor's row: record its block
            // GLOBALLY (evicted + history + row — never drifts)
            let (abs, _) = crate::bidi_ctl::cursor_abs(t, meta.evicted);
            meta.push_mark(CmdMark::at(abs));
        }
        b'D' => {
            if let Some(m) = meta.marks.last_mut() {
                m.exit = exit;
                meta.finishes += 1;
            }
            // a long-running command finished: notify if nobody's watching
            if let Some(t0) = meta.cmd_started.take() {
                if t0.elapsed() >= NOTIFY_AFTER {
                    ev.finished = Some(CmdOutcome::from_exit(exit));
                }
            }
        }
        b'B' => {
            // NEW-02: input begins. Only the wrapper's own B (with the
            // session nonce) may say "at prompt" — a bare `133;B` from a
            // nested program, a `cat`'d file or an ssh host would otherwise
            // let a dropped path be typed with the spawn shell's quoting
            // into whatever is really reading input, with no confirm card,
            // and would move the prompt column `running_cmd` reads from.
            // An untrusted B clears the state instead: something other
            // than our prompt is talking.
            let (abs, col) = crate::bidi_ctl::cursor_abs(t, meta.evicted);
            if !trusted {
                meta.at_prompt = false;
                let started = meta.unproven_started.take();
                if started.is_some_and(|t0| t0.elapsed() >= NOTIFY_AFTER) {
                    ev.finished = Some(CmdOutcome::Unknown);
                }
                // not while a command our own prompt started is running
                if meta.running_cmd.is_empty() && !meta.cmd_pending {
                    meta.unproven_prompt = Some((abs, col));
                }
                return;
            }
            meta.at_prompt = true;
            meta.unproven_prompt = None;
            meta.prompt_col = Some(col);
            meta.prompt_abs = Some(abs);
        }
        _ => {}
    }
}

/// Text of one grid line, trailing padding removed. Wide spacers are not
/// text, so a CJK or emoji row does not acquire phantom spaces.
fn text_of_grid_line<T: EventListener>(
    t: &Term<T>,
    line: alacritty_terminal::index::Line,
) -> String {
    let row = &t.grid()[line];
    (0..t.columns())
        .map(|col| &row[Column(col)])
        .filter(|cell| {
            !cell
                .flags
                .contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER)
        })
        .map(|cell| cell.c)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// Feed one segment and count history evictions EXACTLY. The trick: Grid's
/// scroll_up() advances display_offset by the scrolled amount whenever the
/// offset is non-zero (that's how "stay scrolled up" works) — so park the
/// offset at 1 for the duration of the feed, read how far it moved, and
/// subtract the history growth. What's left is lines evicted past the cap.
/// (Saturates only if one segment scrolls more than the whole scrollback.)
fn feed_counted<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    bytes: &[u8],
    replies: &mut Vec<String>,
) {
    // Queries are split out so each one is answered from the mode the bytes
    // before it just established.
    feed_counted_with(t, meta, bytes, |t, meta| {
        advance_with_kitty_queries(parser, t, meta, bytes, replies);
    });
}

/// The counter around [`feed_counted`]: `feed` hands `bytes` to the parser.
fn feed_counted_with<T: EventListener>(
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    bytes: &[u8],
    feed: impl FnOnce(&mut Term<T>, &mut SessionMeta),
) {
    if bytes.is_empty() {
        return;
    }
    // The primary screen's grid, by name: a read may open or close the
    // alternate screen, and then `grid()` is another one at the end.
    let hist_before = t.primary_grid().history_size();
    let gone_before = t.primary_grid().lines_scrolled();
    feed(t, meta);
    let scrolled = (t.primary_grid().lines_scrolled() - gone_before) as i64;
    // history that shrank (ED3/RIS) counts as evicted too, EasyTer-style
    let growth = t.primary_grid().history_size() as i64 - hist_before as i64;
    let evict = scrolled - growth;
    if evict > 0 {
        meta.evicted += evict as u64;
    }
}

/// What "Reset terminal modes" turns off, as the bytes a well-behaved
/// program would have sent on exit: cursor shown, mouse tracking and focus
/// reports off, cursor keys and keypad back to normal, bracketed paste off,
/// an open synchronized update closed, a line feed that only goes down.
///
/// It is not RIS, and it does not touch colors, the character set or the
/// screen. ConPTY keeps its own copy of the screen and its own attribute
/// state and only sends what changed. A view cleared or recolored behind
/// its back stays wrong until the program happens to repaint.
pub(crate) const MODE_RESET: &[u8] = b"\x1b[?25h\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\
\x1b[?1004l\x1b[?1l\x1b>\x1b[?2004l\x1b[?2026l\x1b[20l";

/// ED 3: drop the saved lines, keep the screen.
pub(crate) const CLEAR_SCROLLBACK: &[u8] = b"\x1b[3J";

/// Bytes from the window rather than the program, through the reader's own
/// counted feed. The lines ED 3 drops count as evicted, so OSC 133 marks
/// and images keep their global rows.
///
/// The parser is the reader's. If a read ended inside an escape sequence,
/// these bytes cut it short; [`reset_keyboard_modes`] has the same property.
pub(crate) fn feed_local<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    bytes: &[u8],
) {
    // none of the sequences above asks a question
    let mut replies = Vec::new();
    feed_region(parser, t, meta, bytes, &mut replies);
}

fn merge_chunk(dst: &mut ChunkEvents, src: ChunkEvents) {
    dst.clean_claude |= src.clean_claude;
    if src.clipboard.is_some() {
        dst.clipboard = src.clipboard;
    }
    if src.cwd.is_some() {
        dst.cwd = src.cwd;
    }
    if src.finished.is_some() {
        dst.finished = src.finished;
    }
    if src.notify.is_some() {
        dst.notify = src.notify;
    }
    // Last one wins, INCLUDING a clear: Some(None) is a real value here, so
    // this cannot test `is_some()` on the inner option.
    if src.progress.is_some() {
        dst.progress = src.progress;
    }
    if src.status.is_some() {
        dst.status = src.status;
    }
    dst.status_queries += src.status_queries;
    // The BiDi filter splits one PTY read into several `Bytes` items. A
    // kitty `CSI ? u` answered in an earlier item must not be dropped when
    // a later item (the text after a stripped BDSM, for example) is merged
    // on top of it.
    dst.pty_replies.extend(src.pty_replies);
}

enum KittySeqKind {
    Push,
    Pop(u16),
    Set,
    Query,
}

struct KittySeq {
    end: usize,
    kind: KittySeqKind,
}

/// A complete `CSI <intermediate> <params> u` starting at `i`.
fn kitty_seq_at(data: &[u8], i: usize) -> Option<KittySeq> {
    if let Some(seq) = kitty_seq_strict(data, i) {
        return Some(seq);
    }
    // vte executes C0 inside a CSI and still completes it. `ESC [ ? NUL u`
    // is a query. The strict scanner misses the NUL, and with the protocol
    // off the parser will not answer, so this has to.
    let end = kitty_query_with_c0(data, i)?;
    Some(KittySeq {
        end,
        kind: KittySeqKind::Query,
    })
}

/// Start of the next kitty sequence at or after `from`, or `data.len()`.
fn next_kitty_seq(data: &[u8], from: usize) -> usize {
    let mut i = crate::esc::next_live(data, from);
    while i < data.len() && kitty_seq_at(data, i).is_none() {
        i = crate::esc::next_live(data, i + 1);
    }
    i
}

/// `0x00..=0x17`, `0x19`, `0x1C..=0x1F`. CAN, SUB and ESC abort the CSI.
fn c0_inside_csi(b: u8) -> bool {
    matches!(b, 0x00..=0x17 | 0x19 | 0x1C..=0x1F)
}

/// A `CSI ? u` query that may contain C0 bytes, the way vte still parses it.
fn kitty_query_with_c0(data: &[u8], i: usize) -> Option<usize> {
    if data.get(i) != Some(&0x1b) || data.get(i + 1) != Some(&b'[') {
        return None;
    }
    let mut j = i + 2;
    while j < data.len() && c0_inside_csi(data[j]) {
        j += 1;
    }
    if data.get(j) != Some(&b'?') {
        return None;
    }
    j += 1;
    while j < data.len() && (matches!(data[j], b'0'..=b'9' | b';') || c0_inside_csi(data[j])) {
        j += 1;
    }
    (data.get(j) == Some(&b'u')).then_some(j + 1)
}

fn kitty_seq_strict(data: &[u8], i: usize) -> Option<KittySeq> {
    if data.get(i) != Some(&0x1b) || data.get(i + 1) != Some(&b'[') {
        return None;
    }
    let inter = *data.get(i + 2)?;
    if !matches!(inter, b'<' | b'>' | b'=' | b'?') {
        return None;
    }
    let mut j = i + 3;
    let param_at = j;
    while j < data.len() && matches!(data[j], b'0'..=b'9' | b';') {
        j += 1;
    }
    if data.get(j) != Some(&b'u') {
        return None;
    }
    let params = &data[param_at..j];
    let kind = match inter {
        b'>' => KittySeqKind::Push,
        b'<' => KittySeqKind::Pop(kitty_pop_count(params)),
        b'=' => KittySeqKind::Set,
        _ => KittySeqKind::Query,
    };
    Some(KittySeq { end: j + 1, kind })
}

/// vte treats a missing or zero parameter as the default, which for pop is 1.
fn kitty_pop_count(params: &[u8]) -> u16 {
    let end = params
        .iter()
        .position(|&b| b == b';')
        .unwrap_or(params.len());
    if end == 0 {
        return 1;
    }
    match std::str::from_utf8(&params[..end])
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
    {
        Some(0) | None => 1,
        Some(n) => n,
    }
}

fn note_screen_swap<T: EventListener>(before_alt: bool, t: &Term<T>, meta: &mut SessionMeta) {
    if before_alt != t.mode().contains(TermMode::ALT_SCREEN) {
        std::mem::swap(&mut meta.kitty_depth, &mut meta.kitty_alt_depth);
    }
}

/// `CSI ? 2026 l`, the exact sequence vte treats as the end of a sync.
const ESU_SEQ: &[u8] = b"\x1b[?2026l";

/// Swallow a synchronized update's buffered bytes. The grid is updated by
/// [`replay_deferred_bidi`] instead, so `stop_sync` must not apply them twice.
struct DiscardSync;

impl alacritty_terminal::vte::ansi::Handler for DiscardSync {}

fn slice_has_esu(mirror: &[u8], bytes: &[u8]) -> bool {
    if bytes.windows(ESU_SEQ.len()).any(|w| w == ESU_SEQ) {
        return true;
    }
    let keep = (ESU_SEQ.len() - 1).min(mirror.len());
    if keep == 0 {
        return false;
    }
    let mut edge = mirror[mirror.len() - keep..].to_vec();
    let take = (ESU_SEQ.len() - 1).min(bytes.len());
    edge.extend_from_slice(&bytes[..take]);
    edge.windows(ESU_SEQ.len()).any(|w| w == ESU_SEQ)
}

/// Apply the held update in stream order, then drop vte's copy of it.
///
/// SCP was removed before those bytes reached vte, so a plain `stop_sync`
/// paints the text and leaves the paragraph mark on the pre-BSU row.
fn release_sync_for_bidi<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
) {
    replay_deferred_bidi(t, meta);
    parser.stop_sync(&mut DiscardSync);
}

fn replay_deferred_bidi<T: EventListener>(t: &mut Term<T>, meta: &mut SessionMeta) {
    let bytes = std::mem::take(&mut meta.sync_mirror);
    let marks = std::mem::take(&mut meta.sync_bidi);
    let mut scratch = Processor::new();
    let mut at = 0;
    for (offset, dir) in marks {
        let offset = offset.min(bytes.len());
        if offset > at {
            apply_visible(&mut scratch, t, &bytes[at..offset]);
            at = offset;
        }
        if bidi_controls_live(t, meta) {
            let (abs, col) = crate::bidi_ctl::cursor_abs(t, meta.evicted);
            meta.bidi_mut().note_scp(dir, abs, col);
        }
    }
    if at < bytes.len() {
        apply_visible(&mut scratch, t, &bytes[at..]);
    }
}

/// Parse `bytes` onto the grid. An inner BSU must not swallow the tail:
/// this is the flush, and the tail is part of the frame being released.
fn apply_visible<T: EventListener>(parser: &mut Processor, t: &mut Term<T>, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    parser.advance(t, bytes);
    if parser.sync_bytes_count() > 0 || parser.sync_timeout().sync_timeout().is_some() {
        parser.stop_sync(t);
    }
}

fn advance_for_sync<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    bytes: &[u8],
) {
    if bytes.is_empty() {
        return;
    }
    // ESU is about to close the update. Replay first so an SCP that sits
    // in the held bytes stamps the row the cursor is on at that point,
    // then let this slice — including the ESU — draw normally.
    if parser.sync_timeout().sync_timeout().is_some()
        && !meta.sync_bidi.is_empty()
        && slice_has_esu(&meta.sync_mirror, bytes)
    {
        release_sync_for_bidi(parser, t, meta);
    }
    let was_open = parser.sync_timeout().sync_timeout().is_some();
    // Captured before `advance` replaces the mirror. An ESU split across
    // the boundary is still this update's end.
    let ends_update = was_open && slice_has_esu(&meta.sync_mirror, bytes);
    let before = parser.sync_bytes_count();
    parser.advance(t, bytes);
    if parser.sync_timeout().sync_timeout().is_none() {
        meta.sync_mirror.clear();
        meta.sync_bidi.clear();
        return;
    }
    let after = parser.sync_bytes_count();
    if ends_update || after < before {
        // Fewer bytes held than before without an ESU: vte's buffer was full,
        // so it applied the old frame, and this chunk began a new one.
        // ESU and a new BSU in this chunk. vte applied the old frame and
        // kept only the new buffer, which is the last `after` bytes of
        // this chunk — the bytes after the final BSU. `after == before`
        // used to leave the old frame in the mirror, so the next SCP
        // replayed it and dropped the start of the new frame.
        let start = bytes.len().saturating_sub(after);
        meta.sync_mirror.clear();
        meta.sync_mirror.extend_from_slice(&bytes[start..]);
        meta.sync_bidi.clear();
    } else if after > before {
        let added = after - before;
        let start = bytes.len().saturating_sub(added);
        meta.sync_mirror.extend_from_slice(&bytes[start..]);
    }
}

/// Bytes with no RIS and no kitty sequence in them. The screen can still
/// swap: a synchronized update that outgrows vte's buffer is applied by
/// whatever bytes come next.
fn feed_text<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    bytes: &[u8],
) {
    let before_alt = t.mode().contains(TermMode::ALT_SCREEN);
    advance_for_sync(parser, t, meta, bytes);
    note_screen_swap(before_alt, t, meta);
}

fn feed_plain<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    bytes: &[u8],
) {
    if bytes.is_empty() {
        return;
    }
    feed_text(parser, t, meta, bytes);
    // Same `ESC c` that [`process_chunk`] records in `saw_ris`. The parser
    // has just cleared both keyboard stacks. The counter has to follow, or
    // the next push is dropped because we still think we are at the cap.
    // It cannot watch the flag: that stays set until the UI reads it, and a
    // push in a later chunk must still count. `ESC c` is RIS even
    // mid-sequence: ESC aborts the CSI.
    if contains_ris(bytes) {
        meta.saw_ris = true;
        meta.kitty_depth = 0;
        meta.kitty_alt_depth = 0;
    }
}

/// RIS the way vte 0.15 sees it from Escape: `c` with no intermediates.
/// A second ESC restarts the sequence. C0 other than CAN/SUB is executed
/// and does not leave Escape. DEL and bytes >= 0x80 are ignored and stay,
/// so `ESC 0x80 c` is RIS.
fn contains_ris(bytes: &[u8]) -> bool {
    let mut i = 0;
    loop {
        i = crate::esc::next_live(bytes, i);
        if i >= bytes.len() {
            break;
        }
        i += 1;
        while i < bytes.len() {
            match bytes[i] {
                0x1b => break,
                0x18 | 0x1a => {
                    i += 1;
                    break;
                }
                0x00..=0x17 | 0x19 | 0x1c..=0x1f | 0x7f | 0x80..=0xff => i += 1,
                b'c' => return true,
                _ => {
                    i += 1;
                    break;
                }
            }
        }
    }
    false
}

/// `CSI =` updates `TermMode` and leaves the push/pop stack stale, which is
/// also what a later alt-screen swap restores. Pop the stale top and push
/// the mode bits now, so both stacks agree with the encoder before the next
/// `1049h`/`1049l`. A zero mode does not push onto an empty stack.
fn repair_keyboard_stack<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
) {
    let flags = crate::keys::protocol_bits(*t.mode());
    advance_for_sync(parser, t, meta, b"\x1b[<u");
    meta.kitty_depth = meta.kitty_depth.saturating_sub(1);
    let revealed = crate::keys::protocol_bits(*t.mode());
    if (flags != 0 || revealed != 0) && meta.kitty_depth < KITTY_STACK_CAP {
        let repair = format!("\x1b[>{flags}u");
        advance_for_sync(parser, t, meta, repair.as_bytes());
        meta.kitty_depth = meta.kitty_depth.saturating_add(1);
    }
}

/// Drop keyboard-mode levels on the current screen only.
///
/// No-op when the protocol is off (the parser never recorded a stack) or
/// the counted depth is 0. A `1049h`/`1049l` visit of the other screen
/// clears the selection, clobbers DECSC, and wipes the alt grid on the way
/// back in — a prompt or Ctrl+Shift+K must not do that. The other screen's
/// stack stays where it is.
///
/// The pop count is the depth, not the flag bits. A stacked layer whose
/// mode is 0 sets no kitty bits, and skipping it would leave the level
/// under it in place. Flag bits from a sequence we did not count are not
/// a stack.
pub(crate) fn reset_keyboard_modes<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
) {
    if !meta.kitty_protocol || meta.kitty_depth == 0 {
        return;
    }
    let pop = format!("\x1b[<{}u", meta.kitty_depth);
    advance_for_sync(parser, t, meta, pop.as_bytes());
    meta.kitty_depth = 0;
}

fn apply_kitty_seq<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    seq: &[u8],
    kind: KittySeqKind,
    replies: &mut Vec<String>,
) {
    if !meta.kitty_protocol {
        // The parser was built with kitty_keyboard false, so it would not
        // answer. The probe still gets the empty mode Rio reports.
        if matches!(kind, KittySeqKind::Query) {
            answer(t, replies, "\x1b[?0u".to_string());
        }
        return;
    }
    match kind {
        KittySeqKind::Push => {
            if meta.kitty_depth >= KITTY_STACK_CAP {
                return;
            }
            advance_for_sync(parser, t, meta, seq);
            meta.kitty_depth = meta.kitty_depth.saturating_add(1);
        }
        KittySeqKind::Pop(n) => {
            advance_for_sync(parser, t, meta, seq);
            meta.kitty_depth = meta.kitty_depth.saturating_sub(n);
        }
        KittySeqKind::Set => {
            advance_for_sync(parser, t, meta, seq);
            repair_keyboard_stack(parser, t, meta);
        }
        KittySeqKind::Query => {
            repair_keyboard_stack(parser, t, meta);
            advance_for_sync(parser, t, meta, seq);
        }
    }
}

/// Feed `bytes`, keeping the kitty stack in sync with what we actually let
/// the parser see.
fn advance_with_kitty_queries<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    bytes: &[u8],
    replies: &mut Vec<String>,
) {
    let mut i = 0;
    while i < bytes.len() {
        if let Some(seq) = kitty_seq_at(bytes, i) {
            apply_kitty_seq(parser, t, meta, &bytes[i..seq.end], seq.kind, replies);
            i = seq.end;
            continue;
        }
        let j = next_kitty_seq(bytes, i + 1);
        feed_plain(parser, t, meta, &bytes[i..j]);
        i = j;
    }
}

/// Carry-merge, scan, split-feed one slice the BiDi filter has already
/// decided the parser should see. OSC 133 markers are consumed here
/// (alacritty would discard them anyway); segments between them feed the
/// emulator, with the cursor read exactly at each mark.
fn process_bytes<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    carry: &mut Vec<u8>,
    data: &[u8],
    live: bool,
) -> ChunkEvents {
    // Most reads leave no carry, so the bytes are used where they are.
    let joined;
    let whole = if carry.is_empty() {
        data
    } else {
        let mut buf = std::mem::take(carry);
        buf.extend_from_slice(data);
        joined = buf;
        &joined
    };
    // A carry starts at an ESC, so with one in front only a scan can say.
    let live = live || whole.len() != data.len();
    let (buf, tail) = whole.split_at(incomplete_tail_start(whole));
    carry.extend_from_slice(tail);
    let mut ev = ChunkEvents::default();
    if buf.is_empty() {
        return ev;
    }
    // Text, colours and cursor moves: no scanner below has anything to find.
    let live = live && crate::esc::next_live(buf, 0) < buf.len();
    // ESC c is RIS. It can share a read with the 1004 that follows it,
    // and the UI only sees the final mode — so the flag has to be here.
    if live && contains_ris(buf) {
        meta.saw_ris = true;
    }
    // Each OSC scanner below finds its sequence by an `ESC ]` prefix, and
    // the read most often has none (SGR-heavy output above all): one search
    // instead of five full passes.
    let has_osc = live && find(buf, b"\x1b]").is_some();
    if has_osc {
        ev.clipboard = scan_osc52(buf);
    }
    // OSC 7 and OSC 9;9 are trusted only at a shell prompt: no command
    // running, Enter not still pending, and not the alt screen. A report
    // that sits after a trusted OSC 133 A in this same slice is trusted
    // even if the command was still running when the slice started — that
    // is the prompt wrapper's own report. The later of the two trusted
    // reports wins. An untrusted or rejected one does not replace a
    // directory already stored.
    let nonce = meta.prompt_nonce.clone();
    let command_active = !meta.running_cmd.is_empty() || meta.cmd_pending;
    if let Some(cwd) = has_osc
        .then(|| {
            trusted_cwd(
                buf,
                command_active,
                t.mode().contains(TermMode::ALT_SCREEN),
                &nonce,
            )
        })
        .flatten()
    {
        meta.cwd = Some(cwd.clone());
        ev.cwd = Some(cwd);
    }
    if has_osc {
        ev.notify = scan_notify(buf);
        ev.progress = scan_progress(buf);
    }
    if live {
        ev.status = meta.status.scan(buf, &mut ev.status_queries);
    }
    let marks = if has_osc {
        find_osc133(buf, &nonce)
    } else {
        Vec::new()
    };
    let mut pos = 0;
    for (s, e, kind, exit, trusted) in marks {
        feed_region(parser, t, meta, &buf[pos..s], &mut ev.pty_replies);
        settle_claude(t, meta, kind, trusted);
        handle_osc133(t, meta, kind, exit, trusted, &mut ev);
        if matches!(kind, b'A' | b'B') {
            meta.prompt_cwd = cmd_prompt_folder(&buf[s..e]).map(|folder| {
                meta.prompts += 1;
                (meta.prompts, folder)
            });
            // its own prompt too where the folder is one Bayan does not take
            meta.cmd_prompt = buf[s..e].starts_with(CMD_PROMPT);
            if meta.cmd_prompt {
                meta.cmd_runs.clear();
                meta.cmd_sent = false;
            }
            meta.prompts_drawn += u64::from(kind == b'B');
        }
        // A new prompt means the previous program is gone. A crashed TUI
        // never pops its keyboard flags; clear the current screen before
        // the shell types. Off, or an empty stack, this is a no-op. A
        // spoofed A (nonce mismatch) must not pop the stack.
        if kind == b'A' && trusted {
            reset_keyboard_modes(parser, t, meta);
        }
        pos = e;
    }
    if live {
        feed_region(parser, t, meta, &buf[pos..], &mut ev.pty_replies);
    } else {
        feed_counted_with(t, meta, buf, |t, meta| feed_text(parser, t, meta, buf));
        meta.images.evict(meta.evicted);
    }
    if let Some(start_abs) = meta.clean_claude_after {
        let first = start_abs as i64 - meta.evicted as i64 - t.grid().history_size() as i64;
        if first < 0 {
            meta.clean_claude_after = None; // startup already scrolled out of view
        } else if t.mode().contains(TermMode::BRACKETED_PASTE) {
            let mut has_input = false;
            let mut has_rule = false;
            let mut has_banner = false;
            for line in first as i32..t.screen_lines() as i32 {
                let row = &t.grid()[alacritty_terminal::index::Line(line)];
                let text: String = (0..t.columns()).map(|c| row[Column(c)].c).collect();
                has_banner |= text.contains("Claude Code v");
                // --resume may paint the transcript and input directly,
                // without the startup version banner. Require its frame
                // as well as bracketed paste, and only inspect new rows.
                let trimmed = text.trim_start();
                has_input |= trimmed.starts_with(">\u{a0}") || trimmed.starts_with("❯\u{a0}");
                has_rule |= trimmed.starts_with("────────");
            }
            if has_banner || (has_input && has_rule) {
                meta.clean_claude_after = None;
                meta.claude_from_abs = Some(meta.evicted + t.grid().history_size() as u64);
                ev.clean_claude = true;
            }
        }
    }
    ev
}

/// One PTY read.
///
/// Order inside the loop is the stream order, and later PRs that touch this
/// function should keep it that way:
/// 1. `Bytes` are parsed first. OSC 133 A/D (inside `process_bytes`) reset
///    bidi. A CSI `?1049` / `?47` / `?1047` in the slice resets bidi even
///    when a second one in the same slice toggles the mode back, so a
///    start/end pair in one read is not invisible.
/// 2. `Bdsm` / `Scp` apply only after the bytes that preceded them, and only
///    while `running_cmd` is set or the alt screen is up. A sequence emitted
///    by `cat` therefore dies on OSC 133 D, and one that arrives at the
///    prompt is ignored.
/// 3. `Ris` resets bidi after the `ESC c` bytes, so alacritty's reset and
///    ours see the same event. `ESC ESC c`, `ESC <C0> c`, and `ESC` plus a
///    byte >= 0x80 then `c` are RIS too.
///
/// `merge_chunk` joins those `Bytes` items and extends `pty_replies`, so a
/// kitty `CSI ? u` answer is kept when the filter splits the read.
///
/// The PTY reader does not call this. It decodes images before taking the
/// terminal lock, then applies the same pieces. Tests share this entry.
/// Neither path calls into Lua: escape sequences, OSC, hyperlinks, bells,
/// and program text stay terminal data.
#[cfg(test)]
pub(crate) fn process_chunk<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    carry: &mut Vec<u8>,
    data: &[u8],
) -> ChunkEvents {
    // Image sequences are lifted out first. Their payloads can hold ESC
    // bytes (the terminator) and are larger than the BiDi filter's hold,
    // so the filter never sees them. What remains is the stream BDSM, SCP,
    // and OSC 133 already understand.
    let mut pieces = meta.image_in.pull(data);
    // Sixel and PNG are decoded before the rest of the chunk mutates the
    // grid. The reader calls the same warm step with the locks released.
    let limits = meta.images.limits();
    meta.image_in.warm(&mut pieces, &limits);
    // The completed payload has left the carry. Charge only what is still open
    // before the decoded image itself is charged. A carry the budget cannot
    // hold is dropped rather than kept for free.
    if !meta.images.sync_inflight(meta.image_in.carry_len()) {
        meta.image_in.abandon();
    }
    let ev = apply_image_pieces(parser, t, meta, carry, pieces);
    // A chunked upload now sits in `pending`. Charge it before the next read.
    if !meta.images.sync_inflight(meta.image_in.carry_len()) {
        meta.image_in.abandon();
    }
    ev
}

/// [`process_bytes`], and the BiDi reset an alt-screen switch in `bytes`
/// asks for. `live` is false when [`crate::esc::next_live`] found nothing.
fn process_filtered<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    carry: &mut Vec<u8>,
    bytes: &[u8],
    live: bool,
) -> ChunkEvents {
    let was_alt = t.mode().contains(TermMode::ALT_SCREEN);
    t.keep_arabic_forms = shown_as_sent(meta, was_alt);
    let part = process_bytes(parser, t, meta, carry, bytes, live);
    if was_alt != t.mode().contains(TermMode::ALT_SCREEN)
        || (live && contains_alt_screen_csi(bytes))
    {
        meta.bidi_mut().reset();
    }
    part
}

/// The longest piece of a read that is taken for a sequence cut by its end.
const CUT_SEQUENCE: usize = 64;

/// No sequence is open in the filters from the bytes before.
fn at_ground(meta: &SessionMeta) -> bool {
    meta.alt_track.at_ground() && meta.esc_filter.at_ground()
}

/// `bytes` through the BiDi filter, and what it lets pass to the parser.
fn filter_bytes<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    carry: &mut Vec<u8>,
    bytes: &[u8],
    ev: &mut ChunkEvents,
) {
    // `?47` / `?1047` / `?1049` for alt_off. Raw bytes, so a
    // CSI split across reads stays open here. An image payload
    // was lifted out above and is not a mode switch.
    meta.alt_track.observe(bytes);
    let items = meta.esc_filter.pull(bytes);
    for item in items {
        match item {
            crate::bidi_ctl::StreamItem::Bytes(bytes) => {
                if bytes.is_empty() {
                    continue;
                }
                let part = process_filtered(parser, t, meta, carry, &bytes, true);
                merge_chunk(ev, part);
            }
            crate::bidi_ctl::StreamItem::Bdsm(mode) => {
                if bidi_controls_live(t, meta) {
                    meta.bidi_mut().mode = mode;
                }
            }
            crate::bidi_ctl::StreamItem::Scp(dir) => {
                if bidi_controls_live(t, meta) {
                    // The cursor motion in front of this SCP is
                    // still in vte's sync buffer. Stamp it when
                    // that buffer is applied, at the offset it
                    // occupies in the mirror.
                    if parser.sync_timeout().sync_timeout().is_some() {
                        meta.sync_bidi.push((meta.sync_mirror.len(), dir));
                    } else {
                        let (abs, col) = crate::bidi_ctl::cursor_abs(t, meta.evicted);
                        meta.bidi_mut().note_scp(dir, abs, col);
                    }
                }
            }
            crate::bidi_ctl::StreamItem::Version => {
                let version = env!("CARGO_PKG_VERSION");
                let name = format!("\x1bP>|Bayan {version}\x1b\\");
                answer(t, &mut ev.pty_replies, name);
            }
            crate::bidi_ctl::StreamItem::Ris => {
                meta.saw_ris = true;
                meta.bidi_mut().reset();
            }
        }
    }
}

fn apply_image_pieces<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    carry: &mut Vec<u8>,
    pieces: Vec<crate::images::Inbound>,
) -> ChunkEvents {
    let mut ev = ChunkEvents::default();
    let (mut len, mut word) = (0, false);
    for piece in &pieces {
        if let crate::images::Inbound::Bytes(bytes) = piece {
            len += bytes.len();
            word |= meta.new_lines.has_word(bytes);
        }
    }
    for piece in pieces {
        match piece {
            crate::images::Inbound::Bytes(bytes) => {
                if bytes.is_empty() {
                    continue;
                }
                // A read is full when much is printed, and then it most often
                // ends inside a colour change. Only that sequence goes through
                // the filters, not all of the text before and after it.
                let mut rest = bytes.as_slice();
                if !at_ground(meta) {
                    let end = crate::esc::find_esc(rest, 0).unwrap_or(rest.len());
                    if end <= CUT_SEQUENCE {
                        filter_bytes(parser, t, meta, carry, &rest[..end], &mut ev);
                        rest = &rest[end..];
                    }
                }
                // Text, colours and cursor moves, with no sequence open from
                // the read before: the filters would pass them through.
                if at_ground(meta) {
                    let live = crate::esc::next_live(rest, 0);
                    if live > 0 && rest.len() - live <= CUT_SEQUENCE {
                        let part = process_filtered(parser, t, meta, carry, &rest[..live], false);
                        merge_chunk(&mut ev, part);
                        rest = &rest[live..];
                    }
                }
                if !rest.is_empty() {
                    filter_bytes(parser, t, meta, carry, rest, &mut ev);
                }
            }
            crate::images::Inbound::Down(rows) => {
                // ESC D goes down without going back to the first column, and
                // scrolls at the bottom, as the host does under a picture.
                let down = b"\x1bD".repeat(rows as usize);
                let part = process_filtered(parser, t, meta, carry, &down, false);
                merge_chunk(&mut ev, part);
            }
            other => {
                let at = place_at(t, meta);
                let effect = meta.images.ingest(other, &at);
                for reply in effect.replies {
                    answer(t, &mut ev.pty_replies, reply);
                }
                // The console host owns the cursor: rows it did not count put
                // its later output on the wrong lines. It passes iTerm2 and
                // Kitty pictures on without reading them, so those stay on
                // the rows they arrived on. Sixel it reads itself, and
                // `Inbound::Down` follows it.
            }
        }
    }
    record_line_times(t, meta);
    crate::new_lines::collect(t, meta, len, word);
    let claude = logged_claude(meta);
    if let Some(log) = meta.log.as_mut() {
        log.collect(t.primary_grid(), meta.evicted, claude);
    }
    ev
}

/// Timestamp newly reached absolute lines. Editing an old row does not
/// rewrite its arrival time; eviction prunes the times with the scrollback.
fn record_line_times<T: EventListener>(t: &Term<T>, meta: &mut SessionMeta) {
    let (current, _) = crate::bidi_ctl::cursor_abs(t, meta.evicted);
    meta.line_times
        .note(current, meta.evicted, std::time::SystemTime::now);
}

fn place_at<T: EventListener>(t: &Term<T>, meta: &SessionMeta) -> crate::images::PlaceAt {
    let (line, col) = crate::bidi_ctl::cursor_abs(t, meta.evicted);
    let history = t.grid().history_size() as u64;
    crate::images::PlaceAt {
        line,
        col,
        columns: t.columns(),
        screen_rows: t.screen_lines(),
        screen_top: meta.evicted.saturating_add(history),
    }
}

/// Feed `bytes`, and clear images on ED / EL / alt-screen / RIS at the
/// cursor those bytes have reached. The control itself is still fed, so
/// the grid and the image store move together.
/// Send a reply of Bayan's own. A program asks its question and then DA1,
/// and takes DA1 answered first as "not supported", so the live listener puts
/// this one after the parser's replies so far. `rest` gets it otherwise.
fn answer<T: EventListener>(t: &Term<T>, rest: &mut Vec<String>, reply: String) {
    rest.extend(t.reply(reply));
}

fn feed_region<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    bytes: &[u8],
    replies: &mut Vec<String>,
) {
    let mut pos = 0;
    while pos < bytes.len() {
        match next_grid_op(&bytes[pos..]) {
            Some((start, end, kind)) => {
                let abs_s = pos + start;
                let abs_e = pos + end;
                feed_counted(parser, t, meta, &bytes[pos..abs_s], replies);
                meta.images.evict(meta.evicted);
                let throws_away = matches!(kind, GridOp::Ed(3) | GridOp::Ris);
                if throws_away && meta.log.is_some() {
                    // What an open synchronized update still holds would go
                    // to the scrollback and out of it in one step.
                    feed_counted_with(t, meta, &bytes[abs_s..abs_e], |t, meta| {
                        release_sync(parser, t, meta);
                    });
                    meta.images.evict(meta.evicted);
                }
                apply_grid_op(kind, t, meta);
                log_before_clear(kind, t, meta);
                feed_counted(parser, t, meta, &bytes[abs_s..abs_e], replies);
                meta.images.evict(meta.evicted);
                if let (GridOp::Ris, Some(log)) = (kind, meta.log.as_mut()) {
                    log.screen_was_reset(t.primary_grid(), meta.evicted);
                }
                pos = abs_e;
            }
            None => {
                feed_counted(parser, t, meta, &bytes[pos..], replies);
                meta.images.evict(meta.evicted);
                break;
            }
        }
    }
}

#[derive(Clone, Copy)]
enum GridOp {
    Ed(u16),
    El(u16),
    Alt(bool),
    Ris,
}

/// What the pane's log has not taken yet goes to it before the program throws
/// it away: `clear` moves the screen into the scrollback and empties that in
/// one read.
fn log_before_clear<T: EventListener>(kind: GridOp, t: &Term<T>, meta: &mut SessionMeta) {
    let claude = logged_claude(meta);
    if let Some(log) = meta.log.as_mut() {
        match kind {
            GridOp::Ed(3) => log.collect_all(t.primary_grid(), meta.evicted, claude),
            GridOp::Ris => log.finish(t.primary_grid(), meta.evicted, claude),
            _ => {}
        }
    }
}

fn apply_grid_op<T: EventListener>(kind: GridOp, t: &Term<T>, meta: &mut SessionMeta) {
    let at = place_at(t, meta);
    match kind {
        GridOp::Ed(3) => meta.images.clear_history(at.screen_top),
        GridOp::Ed(mode) => meta.images.erase_display(mode, at),
        GridOp::El(mode) => meta.images.erase_line(mode, at),
        GridOp::Alt(enter) => meta.images.set_alt(enter),
        GridOp::Ris => meta.images.reset(),
    }
}

/// The next ED, EL, alt-screen CSI, or RIS in `data`, as
/// `(start, end, op)` relative to `data`. Strings (OSC / DCS / APC) are
/// skipped so a payload cannot look like a clear. `None` when the only
/// control left is unfinished: the caller feeds it and the carry holds it.
fn next_grid_op(data: &[u8]) -> Option<(usize, usize, GridOp)> {
    let mut i = 0;
    loop {
        i = crate::esc::next_live(data, i);
        if i >= data.len() {
            return None;
        }
        if let Some((start, end)) = ris_at(data, i) {
            return Some((start, end, GridOp::Ris));
        }
        match data.get(i + 1) {
            Some(b']') | Some(b'P') | Some(b'_') | Some(b'X') | Some(b'^') => {
                i = skip_string(data, i + 2)?;
            }
            Some(b'[') => match classify_grid_csi(data, i) {
                Some((end, Some(op))) => return Some((i, end, op)),
                Some((end, None)) => i = end,
                None => return None,
            },
            Some(_) => i += 1,
            None => return None,
        }
    }
}

/// RIS starting at `i`, including the forms vte accepts (`ESC ESC c`,
/// `ESC <C0> c`). `ESC [` is a CSI, not RIS.
fn ris_at(data: &[u8], i: usize) -> Option<(usize, usize)> {
    if data.get(i) != Some(&0x1b) {
        return None;
    }
    let mut j = i + 1;
    while j < data.len() {
        match data[j] {
            0x1b => j += 1,
            0x18 | 0x1a => return None,
            0x00..=0x17 | 0x19 | 0x1c..=0x1f | 0x7f | 0x80..=0xff => j += 1,
            b'c' => return Some((i, j + 1)),
            _ => return None,
        }
    }
    None
}

fn skip_string(data: &[u8], mut j: usize) -> Option<usize> {
    while j < data.len() {
        match data[j] {
            0x07 | 0x18 | 0x1a => return Some(j + 1),
            0x1b => {
                if data.get(j + 1) == Some(&b'\\') {
                    return Some(j + 2);
                }
                // The ESC aborted the string and starts the next sequence.
                return Some(j);
            }
            _ => j += 1,
        }
    }
    None
}

fn classify_grid_csi(data: &[u8], i: usize) -> Option<(usize, Option<GridOp>)> {
    let mut j = i + 2;
    let private = data.get(j) == Some(&b'?');
    if private {
        j += 1;
    }
    let param_at = j;
    while j < data.len() && matches!(data[j], b'0'..=b'9' | b';' | b':') {
        j += 1;
    }
    let inter_at = j;
    while j < data.len() && (0x20..=0x2f).contains(&data[j]) {
        j += 1;
    }
    if j >= data.len() {
        return None;
    }
    let final_b = data[j];
    if final_b == 0x1b {
        return Some((j, None));
    }
    if !(0x40..=0x7e).contains(&final_b) {
        return Some((j + 1, None));
    }
    let end = j + 1;
    if inter_at != j {
        return Some((end, None));
    }
    let params = &data[param_at..inter_at];
    if private {
        if matches!(final_b, b'h' | b'l') && grid_alt_param(params) {
            return Some((end, Some(GridOp::Alt(final_b == b'h'))));
        }
        // DECSED and DECSEL erase as ED and EL do: nothing is ever protected
        if !matches!(final_b, b'J' | b'K') {
            return Some((end, None));
        }
    }
    if final_b == b'J' {
        return Some((end, Some(GridOp::Ed(grid_first_param(params)))));
    }
    if final_b == b'K' {
        return Some((end, Some(GridOp::El(grid_first_param(params)))));
    }
    Some((end, None))
}

fn grid_first_param(params: &[u8]) -> u16 {
    let end = params
        .iter()
        .position(|&b| b == b';' || b == b':')
        .unwrap_or(params.len());
    if end == 0 {
        return 0;
    }
    std::str::from_utf8(&params[..end])
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

fn grid_alt_param(params: &[u8]) -> bool {
    params.split(|b| *b == b';').any(|p| {
        let head = p.split(|b| *b == b':').next().unwrap_or(p);
        matches!(head, b"1049" | b"47" | b"1047")
    })
}

fn bidi_controls_live<T: EventListener>(t: &Term<T>, meta: &SessionMeta) -> bool {
    t.mode().contains(TermMode::ALT_SCREEN) || !meta.running_cmd.is_empty()
}

/// `CSI ?1049` / `?47` / `?1047` h or l anywhere in the slice.
pub(crate) fn contains_alt_screen_csi(bytes: &[u8]) -> bool {
    let mut i = 0;
    loop {
        i = crate::esc::next_live(bytes, i);
        if i + 3 >= bytes.len() {
            break;
        }
        if bytes.get(i + 1) == Some(&b'[') {
            if let Some((next, changed)) = scan_csi_alt(bytes, i) {
                if changed {
                    return true;
                }
                i = next;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// `(index past the CSI, true when this CSI enters or leaves the alt screen)`.
fn scan_csi_alt(data: &[u8], i: usize) -> Option<(usize, bool)> {
    let mut j = i + 2;
    let private = data.get(j) == Some(&b'?');
    if private {
        j += 1;
    }
    let start = j;
    // `:` starts a subparameter. The mode number is the first one, so
    // `?1049:0h` is still 1049.
    while j < data.len() && matches!(data[j], b'0'..=b'9' | b';' | b':') {
        j += 1;
    }
    let final_b = *data.get(j)?;
    if !(0x40..=0x7e).contains(&final_b) {
        return None;
    }
    let next = j + 1;
    if !private || !matches!(final_b, b'h' | b'l') {
        return Some((next, false));
    }
    let hit = data[start..j].split(|b| *b == b';').any(|p| {
        let head = p.split(|b| *b == b':').next().unwrap_or(p);
        matches!(head, b"1049" | b"47" | b"1047")
    });
    Some((next, hit))
}

/// What stands between the prompt's end and the cursor. `None` when the
/// prompt's row has scrolled out or lies below the cursor.
fn typed_command<T: EventListener>(
    t: &Term<T>,
    evicted: u64,
    prompt_abs: Option<u64>,
    pcol: usize,
) -> Option<String> {
    let cur = t.grid().cursor.point;
    let first = prompt_abs.map_or(cur.line.0 as i64, |abs| {
        abs as i64 - evicted as i64 - t.grid().history_size() as i64
    });
    if first < -(t.grid().history_size() as i64) || first > cur.line.0 as i64 {
        return None;
    }
    let mut s = String::new();
    for line in first as i32..=cur.line.0 {
        let row = &t.grid()[alacritty_terminal::index::Line(line)];
        let start = if line == first as i32 { pcol } else { 0 };
        let end = if line == cur.line.0 {
            cur.column.0
        } else {
            t.columns()
        };
        for c in start..end {
            let cell = &row[Column(c)];
            if cell
                .flags
                .contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER)
            {
                continue;
            }
            s.push(cell.c);
            if let Some(marks) = cell.zerowidth() {
                s.extend(marks);
            }
        }
    }
    Some(s)
}

/// The rest of the typed line when the cursor went back into it.
fn after_cursor<T: EventListener>(t: &Term<T>) -> String {
    use alacritty_terminal::term::cell::Flags;
    let cur = t.grid().cursor.point;
    let mut s = String::new();
    let mut from = cur.column.0;
    for line in cur.line.0..t.screen_lines() as i32 {
        let row = &t.grid()[alacritty_terminal::index::Line(line)];
        let wrap = row.wrap_end();
        for c in from..wrap.unwrap_or(t.columns()) {
            let cell = &row[Column(c)];
            if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                s.push(cell.c);
                s.extend(cell.zerowidth().into_iter().flatten());
            }
        }
        if wrap.is_none() {
            break;
        }
        from = 0;
    }
    s.truncate(s.trim_end().len());
    s
}

/// The row a wrapped line starts on, for a row of it. A narrow pane wraps the
/// prompt itself, and cmd's mark is at its end.
fn line_start_abs<T: EventListener>(t: &Term<T>, evicted: u64, abs: u64) -> u64 {
    let grid = t.grid();
    let top = (evicted + grid.history_size() as u64) as i64;
    let first = -(grid.history_size() as i64);
    let row = abs as i64 - top;
    if row < first || row >= grid.screen_lines() as i64 {
        return abs;
    }
    let mut row = row;
    let wraps = |r: i64| {
        grid[alacritty_terminal::index::Line(r as i32)]
            .wrap_end()
            .is_some()
    };
    while row > first && wraps(row - 1) {
        row -= 1;
    }
    (top + row) as u64
}

/// [`capture_command_core`] as Enter is delivered. The suggestions keep what a
/// shell was given at its own prompt: one that proves itself, or cmd's while
/// cmd runs nothing. `cmd_is_busy` asks Windows, so it is called without a
/// lock, and only for a prompt that looks like cmd's.
fn capture_command<T: EventListener>(
    term: &FairMutex<Term<T>>,
    meta: &Mutex<SessionMeta>,
    cmd_is_busy: impl FnOnce() -> bool,
    several: bool,
) {
    let at_cmd = {
        let m = meta.lock_or_recover();
        !m.at_prompt && m.cmd_prompt && m.unproven_prompt.is_some()
    };
    let cmd_reads = at_cmd && !cmd_is_busy();
    let t = term.lock();
    let mut m = meta.lock_or_recover();
    let (proven, kept) = (m.at_prompt, m.submitted.len());
    capture_command_core(&t, &mut m);
    if !proven && !cmd_reads {
        m.submitted.truncate(kept);
    }
    // several lines at once: the shell reads the rest later
    m.queued |= several && !t.mode().contains(TermMode::ALT_SCREEN);
}

/// On Enter at a prompt, read the typed command straight off the screen
/// (prompt echo included, so history-recalled/edited lines are captured
/// correctly too — EasyTer's technique). Feeds cmd_is_claude.
pub(crate) fn capture_command_core<T: EventListener>(t: &Term<T>, meta: &mut SessionMeta) {
    if t.mode().contains(TermMode::ALT_SCREEN) {
        return;
    }
    if meta.at_prompt || meta.unproven_prompt.is_some() {
        meta.queued = false;
        meta.rejoined = false;
    } else if meta.work() == crate::awake::Work::Command {
        meta.queued = true;
    }
    if !meta.at_prompt {
        if let Some((abs, col)) = meta.unproven_prompt.take() {
            meta.prompt_cwd = None;
            let at_cmd = std::mem::take(&mut meta.cmd_prompt);
            let typed = typed_command(t, meta.evicted, Some(abs), col).unwrap_or_default();
            if at_cmd {
                meta.cmd_runs = typed.trim().to_string();
                meta.cmd_sent = true;
            }
            meta.note_submitted(&typed, after_cursor(t));
            meta.unproven_cmd = typed.trim().to_string();
            // cmd's prompt has no mark of its own: a program can print one.
            // A command typed behind it is the user's doing, so that gets
            // its mark here. No exit code: cmd does not report one.
            let mut mark = CmdMark::at(line_start_abs(t, meta.evicted, abs));
            if !meta.unproven_cmd.is_empty() {
                let out = crate::bidi_ctl::cursor_abs(t, meta.evicted).0 + 1;
                mark.submitted(&meta.unproven_cmd, out);
                // the prompt after `ssh host` is the server's, not its end
                let first = meta.unproven_cmd.split_whitespace().next();
                let ssh = first.is_some_and(|word| crate::bidi::program(word) == "ssh");
                meta.unproven_started = (!ssh).then(std::time::Instant::now);
            }
            meta.push_mark(mark);
            if meta.claude_unproven() {
                // the rows above were drawn by the shell, in logical order
                meta.claude_from_abs = Some(crate::bidi_ctl::cursor_abs(t, meta.evicted).0 + 1);
            }
        }
        return;
    }
    // Every Enter at the prompt, before we know whether the command text
    // is readable. Paste and Enter in one write, Home then Enter, and a
    // wrapped line all leave the cursor at or before the prompt column, so
    // `running_cmd` stays empty. The nonce gate still has to close.
    meta.cmd_pending = true;
    // the output starts on the row below the one Enter was pressed on
    let out = crate::bidi_ctl::cursor_abs(t, meta.evicted).0 + 1;
    if let Some(m) = meta.marks.last_mut() {
        m.out = Some(out);
    }
    let Some(pcol) = meta.prompt_col else {
        return;
    };
    meta.at_prompt = false;
    let Some(s) = typed_command(t, meta.evicted, meta.prompt_abs, pcol) else {
        return;
    };
    meta.note_submitted(&s, after_cursor(t));
    let s = s.trim();
    if let Some(m) = meta.marks.last_mut() {
        m.submitted(s, out);
    }
    if !s.is_empty() {
        meta.running_cmd = s.to_string();
        if crate::bidi::cmd_is_claude(s)
            && !s
                .split_whitespace()
                .any(|arg| matches!(arg, "-p" | "--print"))
        {
            meta.clean_claude_after = Some(out);
            meta.claude_from_abs = meta.clean_claude_after;
        }
        meta.cmd_started = Some(std::time::Instant::now());
    }
}

/// Profiles searched for the oh-my-posh line, in order (pwsh 7, then 5),
/// relative to USERPROFILE. The theme picker edits the same one.
pub const POSH_PROFILES: [&str; 2] = [
    r"Documents\PowerShell\Microsoft.PowerShell_profile.ps1",
    r"Documents\WindowsPowerShell\Microsoft.PowerShell_profile.ps1",
];

/// Pull the oh-my-posh theme path out of a PowerShell profile line like
///   oh-my-posh init pwsh --config "C:\...\night-owl.omp.json" | Invoke-Expression
pub fn parse_posh_config(profile_text: &str) -> Option<String> {
    posh_config_span(profile_text).map(|r| profile_text[r].to_string())
}

/// Byte range of that path in `profile_text`: the first uncommented line
/// that has one. Spawn reads it and the theme picker rewrites it.
pub fn posh_config_span(profile_text: &str) -> Option<std::ops::Range<usize>> {
    for line in profile_text.lines() {
        let l = line.trim();
        if l.starts_with('#') || !l.contains("oh-my-posh") || !l.contains("--config") {
            continue;
        }
        let rest = l[l.find("--config")? + "--config".len()..].trim_start();
        let path = if let Some(q) = rest.strip_prefix('"') {
            q.split('"').next()
        } else if let Some(q) = rest.strip_prefix('\'') {
            q.split('\'').next()
        } else {
            rest.split_whitespace().next()
        };
        if let Some(p) = path.filter(|p| !p.is_empty()) {
            let start = p.as_ptr() as usize - profile_text.as_ptr() as usize;
            return Some(start..start + p.len());
        }
    }
    None
}

/// Grid dimensions handed to alacritty_terminal.
#[derive(Copy, Clone, PartialEq, Eq)]
pub struct TermSize {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// Routes emulator events to the winit loop, tagged with the owning tab's
/// id. PtyWrite matters most: TUIs (Claude Code among them) send ESC[6n and
/// block waiting for the cursor position reply — the exact lesson EasyTer's
/// ReportingScreen taught us; the reply must reach the RIGHT tab's PTY.
///
/// During a PTY read, bells and replies are held in the pane's `EventBatch`
/// and the reader posts them once for the whole read (RESEXHAUST-001).
#[derive(Clone)]
pub struct EventProxy(
    pub EventLoopProxy<UserEvent>,
    pub u64,
    pub Arc<Mutex<EventBatch>>,
);

/// Reply bytes one PTY read may send back to the program. Output can ask
/// any number of questions (`ESC [ c` is three bytes), and every answer
/// used to be its own window event on winit's unbounded queue. A real
/// program asks a handful per read; the rest of a flood is dropped.
pub(crate) const MAX_CHUNK_REPLY_BYTES: usize = 16 * 1024;

/// What one PTY read hands the window thread: at most one bell, one title and
/// one reply write, however many of them the read held.
#[derive(Debug, Default)]
pub(crate) struct ChunkOutput {
    pub bell: bool,
    /// The last title the program set (OSC 0 and 2), empty when it took it back.
    pub title: Option<String>,
    pub replies: String,
}

/// RESEXHAUST-001: alacritty reports each BEL and answers each query through
/// the listener as it parses. While the reader thread processes a chunk
/// (with the term lock held, so nothing from the window thread lands here)
/// those are collected instead of posted. Outside a read they pass through.
#[derive(Debug, Default)]
pub struct EventBatch {
    active: bool,
    out: ChunkOutput,
    clipboard_read_after: Option<Instant>,
}

impl EventBatch {
    pub(crate) fn begin(&mut self) {
        self.active = true;
        self.out = ChunkOutput::default();
    }

    /// `Some(event)` when the event should be posted now.
    pub(crate) fn absorb(&mut self, event: Event) -> Option<Event> {
        if matches!(event, Event::ClipboardLoad(..)) {
            let now = Instant::now();
            if self.clipboard_read_after.is_some_and(|after| now < after) {
                return None;
            }
            self.clipboard_read_after = Some(now + std::time::Duration::from_secs(2));
        }
        if !self.active {
            return Some(event);
        }
        match event {
            Event::Bell => self.out.bell = true,
            Event::Title(title) => self.out.title = Some(title),
            Event::ResetTitle => self.out.title = Some(String::new()),
            Event::PtyWrite(text) => push_reply(&mut self.out.replies, &text),
            other => return Some(other),
        }
        None
    }

    /// End the read. Claude mode's Ctrl+L and Bayan's own replies follow
    /// alacritty's, in the order the reader used to post them. The answers to
    /// `status_queries` go first: a program asks OSC 7501 and then DA1, and
    /// takes a DA1 answer that comes back alone as "not supported".
    pub(crate) fn finish(
        &mut self,
        clean_claude: bool,
        status_queries: usize,
        extra: Vec<String>,
    ) -> ChunkOutput {
        self.active = false;
        let mut out = std::mem::take(&mut self.out);
        if status_queries > 0 {
            let theirs = std::mem::take(&mut out.replies);
            // one is enough however often one read asks
            push_reply(&mut out.replies, crate::status::QUERY_REPLY);
            push_reply(&mut out.replies, &theirs);
        }
        if clean_claude {
            out.replies.push('\x0c');
        }
        for reply in &extra {
            push_reply(&mut out.replies, reply);
        }
        out
    }
}

/// Whole replies only: a reply cut in half would be a broken sequence.
fn push_reply(out: &mut String, reply: &str) {
    if out.len() + reply.len() <= MAX_CHUNK_REPLY_BYTES {
        out.push_str(reply);
    }
}

/// A failed input write is reported once; the next report waits until the
/// window has shown this one, so a full input queue cannot flood the event
/// loop with copies of the same error.
pub(crate) fn first_report(pending: &AtomicBool) -> bool {
    !pending.swap(true, Ordering::AcqRel)
}

/// DEC 2026: vte holds a synchronized update's bytes and leaves its 150 ms
/// timeout to the host; `advance` never checks it. Flush the update when
/// its deadline has passed. Returns the deadline still pending, if any.
fn expire_sync_update<T: EventListener>(
    parser: &mut Processor,
    t: &mut Term<T>,
    meta: &mut SessionMeta,
    now: Instant,
) -> Option<Instant> {
    let deadline = parser.sync_timeout().sync_timeout()?;
    if deadline > now {
        return Some(deadline);
    }
    release_sync(parser, t, meta);
    None
}

/// Put what an open synchronized update holds on the grid and end it.
fn release_sync<T: EventListener>(parser: &mut Processor, t: &mut Term<T>, meta: &mut SessionMeta) {
    if parser.sync_timeout().sync_timeout().is_none() {
        return;
    }
    if meta.sync_bidi.is_empty() {
        parser.stop_sync(t);
        meta.sync_mirror.clear();
    } else {
        // stop_sync would paint the text and leave SCP on the pre-BSU
        // row. Replay so the mark and any saved cursor land together.
        release_sync_for_bidi(parser, t, meta);
    }
}

/// The timer for [`expire_sync_update`]. The reader blocks in `read`, so a
/// program that begins an update and never ends it (or ends it after a
/// long pause) froze the pane, typing included, until 2 MiB piled up. The
/// reader sends each pending deadline here; the thread ends when the
/// reader drops its sender.
fn spawn_sync_watchdog<T: EventListener + Send + 'static>(
    term: Arc<FairMutex<Term<T>>>,
    meta: Arc<Mutex<SessionMeta>>,
    parser: Arc<Mutex<Processor>>,
    batch: Arc<Mutex<EventBatch>>,
    on_flush: impl Fn(ChunkOutput) + Send + 'static,
) -> (mpsc::Sender<Instant>, std::thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel::<Instant>();
    let handle = std::thread::spawn(move || {
        while let Ok(mut deadline) = rx.recv() {
            loop {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(later) => {
                        deadline = later;
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                // term, then meta, then parser: the reader's order.
                let (pending, out) = {
                    let mut t = term.lock();
                    let mut m = meta.lock_or_recover();
                    let mut p = parser.lock_or_recover();
                    batch.lock_or_recover().begin();
                    let pending = expire_sync_update(&mut p, &mut t, &mut m, Instant::now());
                    (
                        pending,
                        batch.lock_or_recover().finish(false, 0, Vec::new()),
                    )
                };
                match pending {
                    // a later BSU moved the deadline
                    Some(later) => deadline = later,
                    None => {
                        on_flush(out);
                        break;
                    }
                }
            }
        }
    });
    (tx, handle)
}

/// The colours the window paints with, for OSC 4/10/11/12 queries: the 256
/// indexed colours, then foreground, background and cursor (alacritty's
/// indices 256, 257, 258). One table: every pane shares the theme.
pub type QueryColors = [(u8, u8, u8); 259];

static QUERY_COLORS: std::sync::RwLock<Option<QueryColors>> = std::sync::RwLock::new(None);

/// The renderer that is about to paint publishes its colours here. Says what
/// to tell the programs that asked to hear of it (mode 2031), when the colours
/// went from dark to light or back.
#[must_use]
pub fn set_query_colors(colors: QueryColors) -> Option<&'static str> {
    let old = QUERY_COLORS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .replace(colors)?;
    let now = color_scheme(&colors);
    (color_scheme(&old) != now).then_some(now)
}

/// The report of a dark (1) or a light (2) background: the answer to
/// `CSI ? 996 n`, and the notice of mode 2031.
fn color_scheme(colors: &QueryColors) -> &'static str {
    use crate::a11y::relative_luminance;
    use alacritty_terminal::vte::ansi::NamedColor;
    let of = |name: NamedColor| relative_luminance(colors[name as usize]);
    if of(NamedColor::Background) > of(NamedColor::Foreground) {
        "\x1b[?997;2n"
    } else {
        "\x1b[?997;1n"
    }
}

/// An OSC 4/10/11/12 query answered from `colors`, or `None` for an index
/// the table has no colour for (or no table yet). Claude Code, Codex and
/// Neovim pick a light or dark theme from the OSC 11 answer.
fn color_reply(
    colors: Option<&QueryColors>,
    index: usize,
    format: &(dyn Fn(alacritty_terminal::vte::ansi::Rgb) -> String + Sync + Send),
) -> Option<String> {
    let &(r, g, b) = colors?.get(index)?;
    Some(format(alacritty_terminal::vte::ansi::Rgb { r, g, b }))
}

/// Primary DA (CSI `c`). Alacritty answers VT102, `\x1b[?6c`, which does
/// not list Sixel. With a passthrough host the reply is VT420 plus
/// parameter 4, the Sixel attribute. Parameter 4 is never the level
/// `64`: apps look for a `;4` parameter, and inbox conhost still strips
/// DCS, so advertising it there makes `img2sixel` and `chafa` emit a
/// sequence that never arrives.
pub(crate) fn da1_reply(passthrough: bool) -> &'static str {
    if passthrough {
        "\u{1b}[?64;4c"
    } else {
        "\u{1b}[?6c"
    }
}

/// True when `reply` is a primary DA whose parameters, after the terminal
/// level, include `4`.
#[cfg(test)]
pub(crate) fn da1_advertises_sixel(reply: &str) -> bool {
    let Some(rest) = reply.strip_prefix("\u{1b}[?") else {
        return false;
    };
    let Some(rest) = rest.strip_suffix('c') else {
        return false;
    };
    rest.split(';').skip(1).any(|param| param == "4")
}

/// Alacritty's primary DA becomes [`da1_reply`]. Cursor reports and every
/// other write are left as they are.
pub(crate) fn map_pty_reply(text: String, passthrough: bool) -> String {
    if text == "\u{1b}[?6c" {
        let reply = da1_reply(passthrough);
        if reply == text {
            text
        } else {
            reply.to_string()
        }
    } else {
        text
    }
}

/// A colour query becomes its reply; an unanswerable one is dropped
/// (`None`); every other event passes through.
fn answer_color_query(event: Event, colors: Option<&QueryColors>) -> Option<Event> {
    match event {
        Event::ColorRequest(index, format) => {
            color_reply(colors, index, &*format).map(Event::PtyWrite)
        }
        Event::ColorSchemeRequest => colors.map(|c| Event::PtyWrite(color_scheme(c).into())),
        other => Some(other),
    }
}

/// Cell size shared by every pane, and each pane's grid. `CSI 14 t` is
/// rows × cell height by cols × cell width. Zero means the renderer has
/// not measured a cell yet, and the query is then refused.
struct TextArea {
    cell_w: u16,
    cell_h: u16,
    grids: HashMap<u64, (u16, u16)>,
}

static TEXT_AREA: std::sync::LazyLock<RwLock<TextArea>> = std::sync::LazyLock::new(|| {
    RwLock::new(TextArea {
        cell_w: 0,
        cell_h: 0,
        grids: HashMap::new(),
    })
});

/// The renderer's cell, in pixels. A non-finite or sub-pixel value counts
/// as unknown.
pub fn set_text_area_cell(cell_w: f32, cell_h: f32) {
    let mut area = TEXT_AREA
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    area.cell_w = px_u16(cell_w);
    area.cell_h = px_u16(cell_h);
}

/// This pane's grid, in cells. Paired with [`set_text_area_cell`].
pub fn set_text_area_grid(id: u64, cols: usize, rows: usize) {
    let mut area = TEXT_AREA
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    area.grids.insert(id, (u16_len(cols), u16_len(rows)));
}

pub(crate) fn clear_text_area_grid(id: u64) {
    TEXT_AREA
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .grids
        .remove(&id);
}

fn u16_len(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

fn px_u16(v: f32) -> u16 {
    if !v.is_finite() || v < 0.5 {
        return 0;
    }
    let rounded = v.round();
    if rounded > f32::from(u16::MAX) {
        return u16::MAX;
    }
    // `rounded` is an integer in 1..=65535.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        rounded as u16
    }
}

fn text_area_for(id: u64) -> Option<WindowSize> {
    let area = TEXT_AREA
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let &(cols, rows) = area.grids.get(&id)?;
    if area.cell_w == 0 || area.cell_h == 0 || cols == 0 || rows == 0 {
        return None;
    }
    Some(WindowSize {
        num_cols: cols,
        num_lines: rows,
        cell_width: area.cell_w,
        cell_height: area.cell_h,
    })
}

/// `CSI 14 t` answered from `area`, via alacritty's formatter
/// (`CSI 4 ; height ; width t`). `None` when the window has no metrics yet.
fn text_area_reply(
    area: Option<WindowSize>,
    format: &(dyn Fn(WindowSize) -> String + Sync + Send),
) -> Option<String> {
    area.map(format)
}

/// Colour, text-area, and clipboard queries, before the batch. A `PtyWrite`
/// joins the read's 16 KiB cap. `ClipboardLoad` stays a notice: the
/// formatter is not called, so no clipboard bytes (and no empty OSC 52)
/// are written. `None` drops the event.
fn prepare_event(pane: u64, event: Event) -> Option<Event> {
    match event {
        Event::TextAreaSizeRequest(format) => {
            text_area_reply(text_area_for(pane), &*format).map(Event::PtyWrite)
        }
        Event::ClipboardLoad(kind, format) => {
            // `format(text)` is the OSC 52 reply. It is not called.
            Some(Event::ClipboardLoad(kind, format))
        }
        other => {
            let colors = QUERY_COLORS
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            answer_color_query(other, colors.as_ref())
        }
    }
}

/// Bytes `Session::write` handed the PTY thread. `wait` blocks until some arrive.
#[cfg(test)]
pub(crate) struct HeadlessWrite(Arc<(Mutex<Vec<u8>>, std::sync::Condvar)>);

#[cfg(test)]
impl HeadlessWrite {
    pub(crate) fn wait(&self) -> Vec<u8> {
        let (lock, cv) = &*self.0;
        let mut buf = lock.lock().unwrap_or_else(|e| e.into_inner());
        let start = Instant::now();
        while buf.is_empty() {
            let left = std::time::Duration::from_secs(2).saturating_sub(start.elapsed());
            if left.is_zero() {
                break;
            }
            let (next, _) = cv
                .wait_timeout(buf, left)
                .unwrap_or_else(|e| e.into_inner());
            buf = next;
        }
        std::mem::take(&mut *buf)
    }
}

#[cfg(test)]
#[derive(Clone)]
struct HeadlessOut(Arc<(Mutex<Vec<u8>>, std::sync::Condvar)>);

#[cfg(test)]
impl std::io::Write for HeadlessOut {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut buf = self.0 .0.lock().unwrap_or_else(|e| e.into_inner());
        buf.extend_from_slice(data);
        self.0 .1.notify_all();
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[derive(Debug)]
struct IdleChild;

#[cfg(test)]
impl portable_pty::ChildKiller for IdleChild {
    fn kill(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(IdleChild)
    }
}

#[cfg(test)]
impl Child for IdleChild {
    fn try_wait(&mut self) -> std::io::Result<Option<portable_pty::ExitStatus>> {
        Ok(Some(portable_pty::ExitStatus::with_exit_code(0)))
    }
    fn wait(&mut self) -> std::io::Result<portable_pty::ExitStatus> {
        Ok(portable_pty::ExitStatus::with_exit_code(0))
    }
    /// Of no process, so nothing runs in it.
    fn process_id(&self) -> Option<u32> {
        Some(u32::MAX)
    }
    #[cfg(windows)]
    fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
        None
    }
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        // Answered here, on the reader thread, so a reply joins this
        // read's batch and its 16 KiB cap: a flood of queries must not
        // become one window event per query.
        let Some(event) = prepare_event(self.1, event) else {
            return;
        };
        let event = match event {
            Event::PtyWrite(text) => Event::PtyWrite(map_pty_reply(
                text,
                portable_pty::conpty_passthrough_active(),
            )),
            other => other,
        };
        let Some(event) = self.2.lock_or_recover().absorb(event) else {
            return;
        };
        let mapped = match event {
            Event::PtyWrite(text) => UserEvent::PtyWrite(self.1, text),
            Event::Wakeup => UserEvent::Wakeup(self.1),
            // the bell: Claude Code rings it when waiting for an approval —
            // the cockpit's attention signal
            Event::Bell => UserEvent::Bell(self.1),
            Event::Exit => UserEvent::Exit(self.1),
            // Forwarded, not answered. The formatter was dropped above.
            Event::ClipboardLoad(kind, _) => UserEvent::ClipboardLoad(self.1, kind),
            _ => return,
        };
        let _ = self.0.send_event(mapped);
    }

    fn reply(&self, text: String) -> Option<String> {
        match self.2.lock_or_recover().absorb(Event::PtyWrite(text)) {
            Some(Event::PtyWrite(text)) => Some(text),
            _ => None,
        }
    }
}

/// What ends a word for a double-click and for copy mode's word motions:
/// alacritty's ASCII set, and the punctuation of the scripts that do not use
/// it. Without the second part a double-click takes `你好，世界！` whole.
fn word_breaks() -> String {
    format!(
        "{}\u{3000}，。、；：！？（）「」『』《》〈〉【】…،؛؟«»“”„‹›",
        alacritty_terminal::term::SEMANTIC_ESCAPE_CHARS
    )
}

pub struct Session {
    term: Arc<FairMutex<Term<EventProxy>>>,
    meta: Arc<Mutex<SessionMeta>>,
    writer: crate::pty_writer::PtyWriter,
    /// Set while a `PtyWriteFailed` is in flight (see [`first_report`]).
    write_error: Arc<AtomicBool>,
    proxy: EventLoopProxy<UserEvent>,
    id: u64,
    master: Option<Box<dyn MasterPty + Send>>,
    child: Option<Box<dyn Child + Send + Sync>>,
    /// Once, on kill. A mux pane tells the server; detach clears the armed
    /// flag inside the hook so the remote process keeps running.
    on_kill: Option<Box<dyn FnOnce() + Send>>,
    on_resize: Option<Box<dyn Fn(u16, u16) + Send + Sync>>,
    /// Command line this pane was spawned with. Drag-drop quoting follows it,
    /// not whatever the settings say now — the live shell is the one reading.
    /// When anything was last written to the program: its echo is newer.
    pub(crate) wrote_at: std::time::Instant,
    /// The last [`Self::look_ahead`], and whether it found nothing running.
    looked: Option<(std::time::Instant, bool)>,
    shell: String,
    /// Bash/WSL integration scripts, removed when the pane closes.
    integration_dir: Option<std::path::PathBuf>,
    /// The reader thread's VTE parser. Shell exit resets keyboard modes
    /// through this one, so a sequence the child already started is the
    /// machine that sees the pop. A fresh `Processor` would leave this one
    /// mid-CSI and the next byte would not be text.
    parser: Arc<Mutex<Processor>>,
    /// While set, the reader does not consume the PTY. Output therefore stays
    /// in the pipe and applies backpressure instead of being dropped or
    /// accumulated in an unbounded Bayan-side queue.
    output_paused: Arc<AtomicBool>,
    /// `SessionMeta::log` is set. The tab label asks on every frame.
    logging: Arc<AtomicBool>,
    /// One queued `Wakeup` is enough however many reads it covers: the window
    /// looks at the grid, not at the event. Windows delivers a paint only
    /// once the event queue is empty, so an event per read starved it.
    wake: Arc<crate::pace::Wake>,
    gate: crate::pace::Gate,
    backlog: Arc<crate::pack::Backlog>,
}

/// BAYAN-015: `meta` and `parser` are shared between the reader thread and
/// the UI. A panic on one side while holding the lock poisons it, and a
/// plain `.lock().unwrap()` on the other side would then abort the whole
/// window — every tab — over one bad pane. The data is plain state, so the
/// poisoned guard is taken over and used as-is.
pub(crate) trait LockExt<T> {
    fn lock_or_recover(&self) -> std::sync::MutexGuard<'_, T>;
}

impl<T> LockExt<T> for Mutex<T> {
    fn lock_or_recover(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Meta half of the frame photograph, shared by the full and facts-only
/// fills. Marks convert to grid space here; the finish announcement keeps
/// its global row so eviction cannot drop it.
fn fill_meta(
    m: &mut SessionMeta,
    frame: &mut crate::pane_frame::PaneFrame,
    cell_px: Option<(u32, u32)>,
) {
    frame.marks.clear();
    frame.marks.extend(
        m.marks
            .iter()
            .filter(|c| c.abs >= m.evicted)
            .map(|c| ((c.abs - m.evicted) as usize, c.exit)),
    );
    frame.last_finished = m
        .marks
        .iter()
        .rev()
        .find(|mark| mark.exit.is_some())
        .map(|mark| (m.finishes, mark.exit));
    frame.running_cmd.clone_from(&m.running_cmd);
    frame.submitted.append(&mut m.submitted);
    frame.claude = m.claude_running();
    frame.cmd_started = m.cmd_started;
    frame.cwd.clone_from(&m.cwd);
    frame.prompt_cwd.clone_from(&m.prompt_cwd);
    frame.bidi = m.bidi.clone();
    frame.evicted = m.evicted;
    frame.bidi_reorder = m.bidi_reorder;
    frame.tracked_alt = m.alt_track.on();
    if let Some((cw, ch)) = cell_px {
        m.images.set_cell_px(cw, ch);
        frame.images = m.images.snapshot();
    }
}

/// Live viewport facts, copied out under one lock. The scrollbar, output
/// following, and page steps read these between frames.
#[derive(Clone, Copy)]
pub struct ScrollFacts {
    pub rows: usize,
    pub history: u64,
    pub offset: u64,
    pub alt: bool,
}

/// The facts the Claude-restoration policy and the click hit-test need,
/// copied out under term then meta — the reader's order, never nested long.
#[derive(Clone)]
pub struct ClaudeFacts {
    pub bidi: Arc<crate::bidi_ctl::BidiState>,
    /// A command is running, by a prompt mark that carries the nonce.
    pub running: bool,
    pub claude: bool,
    pub bidi_reorder: Option<crate::bidi_ctl::BidiReorder>,
    pub tracked_alt: bool,
    pub evicted: u64,
    pub claude_from_abs: Option<u64>,
    pub term_alt: bool,
}

/// The drag's renderer layout and anchor, paired for the selection intent.
pub(crate) type DragLayout<'a> = (
    (&'a crate::render::Renderer, crate::render::Rect),
    (
        alacritty_terminal::index::Point,
        alacritty_terminal::index::Side,
    ),
);

/// One visible row's hit-test photograph: the cells, the painter's
/// direction, and the gates the click column needs.
pub struct RowSnapshot {
    pub cols: usize,
    pub row: i32,
    pub alt: bool,
    pub reorder: bool,
    pub history: u64,
    pub offset: u64,
    pub cells: Vec<crate::render::SnapCell>,
    pub dir: crate::bidi_ctl::ParagraphDir,
    pub bidi_row: bool,
}

/// The peek row's hit-test photograph (the history line above the viewport).
pub struct PeekSnapshot {
    pub cols: usize,
    pub alt: bool,
    pub history: u64,
    pub offset: u64,
    pub cells: Vec<crate::render::SnapCell>,
}

/// BAYAN-014: a Session that goes away for any reason takes its shell with
/// it. Killing a child that already exited is a harmless error.
impl Drop for Session {
    fn drop(&mut self) {
        self.kill();
        clear_text_area_grid(self.id);
        if let Some(dir) = self.integration_dir.take() {
            crate::shellint::remove_integration_dir(&dir);
        }
    }
}

/// The pipes and the optional process behind a [`Session`]. A local ConPTY
/// fills `master` and `child`. A mux view leaves them empty and sets the hooks.
pub struct SessionIo {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub master: Option<Box<dyn MasterPty + Send>>,
    pub child: Option<Box<dyn Child + Send + Sync>>,
    pub on_resize: Option<Box<dyn Fn(u16, u16) + Send + Sync>>,
    pub on_kill: Option<Box<dyn FnOnce() + Send>>,
}

/// Everything [`Session::from_parts`] needs besides the byte streams.
pub struct SessionArgs {
    pub size: TermSize,
    pub proxy: EventLoopProxy<UserEvent>,
    pub id: u64,
    pub scrollback: usize,
    pub shell: String,
    pub kitty_protocol: bool,
    pub prompt_nonce: String,
    /// The pixel budget every pane of this process charges.
    pub images: Arc<crate::images::ImageBudget>,
    /// Shell-integration scripts written for this pane. Dropped (and the
    /// directory deleted) if the session cannot be built. A mux view has none.
    pub(crate) integration: crate::shellint::IntegrationDir,
    pub io: SessionIo,
}

/// Select the whole retained buffer on `t`: the topmost scrollback cell to
/// the bottom-right cell of the live screen. `Simple` is what
/// `selection_to_string` reads without adding the trailing line a `Lines`
/// selection appends. The bounds come from the grid, so scrolling or a
/// resize cannot leave the selection short. Free so the range rule is
/// unit-tested without a PTY.
fn select_all_term<T: EventListener>(t: &mut Term<T>) {
    use alacritty_terminal::index::{Point, Side};
    use alacritty_terminal::selection::SelectionType;
    let mut sel = Selection::new(
        SelectionType::Simple,
        Point::new(t.topmost_line(), Column(0)),
        Side::Left,
    );
    sel.update(
        Point::new(t.bottommost_line(), t.last_column()),
        Side::Right,
    );
    t.selection = Some(sel);
}

impl Session {
    // `raw_argv` is the one extra fact a `-- command` needs, and the shared
    // image budget is its own argument: folding it into a config struct
    // would hide that every pane charges the same counter. Each of the
    // others is a property of this pane.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        size: TermSize,
        proxy: EventLoopProxy<UserEvent>,
        id: u64,
        start_cwd: Option<&str>,
        scrollback: usize,
        shell: &str,
        kitty_protocol: bool,
        // `Some` when the user passed `-- command`: those arguments are the
        // process, and Bayan does not append its PowerShell or cmd wrapper.
        // `None` is every other launch, including a `-p` profile.
        raw_argv: Option<&[String]>,
        // This process token is elevated. PowerShell is not given an
        // oh-my-posh line.
        elevated: bool,
        // Every pane charges this one counter.
        images: Arc<crate::images::ImageBudget>,
        // `"shell_integration": false` launches the shell without prompt marks.
        shell_integration: bool,
        aliases: &crate::aliases::Aliases,
        // Extra environment a custom profile asks for. Empty for a detected
        // shell or the default launch. BAYAN_* keys are filtered upstream.
        env: &[(String, String)],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let prompt_nonce = fresh_prompt_nonce();
        // The launch material — program, args, generated env, scripts — is
        // assembled behind one seam, testable as data without a PTY.
        let prepared = crate::shellint::prepare(
            shell,
            raw_argv,
            crate::shellint::Policy {
                enabled: shell_integration,
                elevated,
                nonce: prompt_nonce.clone(),
            },
            aliases,
        )?;
        let pty = native_pty_system();
        let pair = pty.openpty(PtySize {
            rows: size.rows as u16,
            cols: size.cols as u16,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let mut cmd = CommandBuilder::new(&prepared.program);
        // Filter the inherited environment BEFORE applying the generated
        // integration env: the strip removes BAYAN_ prefixes, and the nonce
        // variable (BAYAN_PROMPT_NONCE) must survive it.
        sanitize_elevated_environment(&mut cmd, elevated);
        for arg in &prepared.args {
            cmd.arg(arg);
        }
        for (key, value) in &prepared.env {
            cmd.env(key, value);
        }
        // what programs key their terminal features on: Claude Code, ripgrep,
        // delta and the rest read these before deciding what to emit
        terminal_environment(&mut cmd);
        // not this process's own PATH: a program installed since Bayan started
        // is only in the one read from the registry
        let path = cmd.get_env("PATH").unwrap_or_default();
        if let Some(path) = crate::portable::path_with_tools(path) {
            cmd.env("PATH", path);
        }
        // A custom profile's environment is user-authored config, not
        // inherited bytes: it is applied after the generated integration and
        // terminal variables so an explicit choice wins.
        for (key, value) in env {
            cmd.env(key, value);
        }
        // requested dir (a restored tab, or "new tab inherits the cwd"),
        // else the launcher's directory, else home.
        // accept_local_cwd runs BEFORE any probe: a UNC path must not be
        // opened. usable_spawn_dir then rejects a remote drive and a reparse
        // point, and only then calls is_dir.
        let dir = start_cwd
            .and_then(accept_local_cwd)
            .filter(|d| usable_spawn_dir(d))
            .or_else(launcher_dir)
            .or_else(|| std::env::var("USERPROFILE").ok());
        if let Some(d) = &dir {
            cmd.cwd(d);
        }
        let reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let session = Self::from_parts(SessionArgs {
            size,
            proxy,
            id,
            scrollback,
            shell: shell.to_string(),
            kitty_protocol,
            prompt_nonce: prepared.nonce,
            images,
            integration: prepared.scripts,
            io: SessionIo {
                reader,
                writer,
                master: Some(pair.master),
                child: Some(child),
                on_resize: None,
                on_kill: None,
            },
        })?;
        session.meta.lock_or_recover().initial_cwd = dir;
        Ok(session)
    }

    /// A pane fed by `io` instead of a ConPTY this process opened. Local
    /// spawn and a mux reattach share the reader thread, so VT handling
    /// does not fork.
    pub fn from_parts(args: SessionArgs) -> Result<Self, Box<dyn std::error::Error>> {
        let SessionArgs {
            size,
            proxy,
            id,
            scrollback,
            shell,
            kitty_protocol,
            prompt_nonce,
            images,
            integration,
            io,
        } = args;
        let SessionIo {
            mut reader,
            writer,
            master,
            mut child,
            on_resize,
            mut on_kill,
        } = io;
        let config = Config {
            scrolling_history: scrollback,
            // Off unless the user opted in. The flag gates every stack
            // mutation inside alacritty, including forms our scanner does
            // not recognize (`CSI > 1 NUL u`, a C0 before the intermediate,
            // a `:` sub-parameter). Queries while off are answered by
            // `process_chunk`, not by the parser.
            kitty_keyboard: kitty_protocol,
            // A copy stays on Bayan's scanner (alacritty will not emit
            // ClipboardStore). A query is delivered as ClipboardLoad so
            // the proxy can forward it. The proxy writes no reply.
            osc52: Osc52::OnlyPaste,
            semantic_escape_chars: word_breaks(),
            ..Config::default()
        };
        let batch = Arc::new(Mutex::new(EventBatch::default()));
        let term = Arc::new(FairMutex::new(Term::new(
            config,
            &size,
            EventProxy(proxy.clone(), id, Arc::clone(&batch)),
        )));

        let mut session_meta = SessionMeta {
            kitty_protocol,
            prompt_nonce,
            ..SessionMeta::default()
        };
        session_meta.share_image_budget(images);
        let meta = Arc::new(Mutex::new(session_meta));
        let parser = Arc::new(Mutex::new(Processor::new()));
        let output_paused = Arc::new(AtomicBool::new(false));
        let reader_paused = Arc::clone(&output_paused);
        let logging = Arc::new(AtomicBool::new(false));
        let reader_logging = Arc::clone(&logging);
        let capture_term = Arc::clone(&term);
        let capture_meta = Arc::clone(&meta);
        let pid = child.as_ref().and_then(|c| c.process_id());
        let error_proxy = proxy.clone();
        let write_error = Arc::new(AtomicBool::new(false));
        let writer_error = Arc::clone(&write_error);
        let writer = match crate::pty_writer::PtyWriter::spawn(
            writer,
            move |bytes| {
                // Capture at delivery, immediately before the shell can react.
                if submits_a_command(bytes) {
                    let busy = || pid.is_none_or(crate::process::cmd_is_busy);
                    capture_command(&capture_term, &capture_meta, busy, several_lines(bytes));
                }
            },
            move |error| {
                if first_report(&writer_error) {
                    let _ =
                        error_proxy.send_event(UserEvent::PtyWriteFailed(id, error.to_string()));
                }
            },
        ) {
            Ok(writer) => writer,
            Err(error) => {
                if let Some(child) = child.as_mut() {
                    let _ = child.kill();
                }
                if let Some(hook) = on_kill.take() {
                    hook();
                }
                return Err(error.into());
            }
        };
        let term2 = Arc::clone(&term);
        let meta2 = Arc::clone(&meta);
        let parser2 = Arc::clone(&parser);
        let input_proxy = proxy.clone();
        let sync_proxy = proxy.clone();
        let wake = Arc::new(crate::pace::Wake::default());
        let (reader_wake, sync_wake) = (Arc::clone(&wake), Arc::clone(&wake));
        let backlog = crate::pack::Backlog::new(&term);
        let reader_backlog = Arc::clone(&backlog);
        let (sync_tx, _) = spawn_sync_watchdog(
            Arc::clone(&term),
            Arc::clone(&meta),
            Arc::clone(&parser),
            Arc::clone(&batch),
            move |out| {
                if !out.replies.is_empty() {
                    let _ = sync_proxy.send_event(UserEvent::PtyWrite(id, out.replies));
                }
                if out.bell {
                    let _ = sync_proxy.send_event(UserEvent::Bell(id));
                }
                if let Some(title) = out.title {
                    let _ = sync_proxy.send_event(UserEvent::Title(id, title));
                }
                if sync_wake.announce() {
                    let _ = sync_proxy.send_event(UserEvent::Wakeup(id));
                }
            },
        );
        std::thread::spawn(move || {
            let mut carry: Vec<u8> = Vec::new();
            let mut buf = [0u8; PTY_READ];
            let mut reads = crate::pace::Reads::default();
            loop {
                // Do not read while paused. The PTY keeps the bytes, and a
                // chatty child eventually blocks on its own write rather than
                // Bayan allocating an unbounded pending-output buffer.
                while reader_paused.load(Ordering::Acquire) {
                    std::thread::park_timeout(std::time::Duration::from_millis(25));
                }
                let read_at = std::time::Instant::now();
                // One byte can be one line. While the pane is logged, a read
                // may not bring more lines than the scrollback keeps for the
                // log to take them from.
                let logged = reader_logging.load(Ordering::Acquire);
                let room = if logged {
                    (scrollback / 2).clamp(256, PTY_READ)
                } else {
                    PTY_READ
                };
                match reader.read(&mut buf[..room]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let got_at = std::time::Instant::now();
                        crate::prof::output_read();
                        // Lift and decode images before taking the terminal
                        // lock. A large sixel or PNG must not freeze the UI
                        // thread, which draws under that lock.
                        let (filter, pieces) = {
                            let mut m = meta2.lock_or_recover();
                            let limits = m.images.limits();
                            let mut filter = std::mem::take(&mut m.image_in);
                            let mut pieces = filter.pull(&buf[..n]);
                            // Drop the meta guard before decoding.
                            drop(m);
                            filter.warm(&mut pieces, &limits);
                            (filter, pieces)
                        };
                        let (ev, out, sync_deadline) = {
                            // term, then meta, then parser. reset_keyboard
                            // on the UI thread takes the same order. The
                            // batch opens and closes under the term lock,
                            // so only this read's events are collected.
                            let lock_at = std::time::Instant::now();
                            let mut t = term2.lock();
                            let locked_at = std::time::Instant::now();
                            let mut m = meta2.lock_or_recover();
                            let mut p = parser2.lock_or_recover();
                            m.image_in = filter;
                            let carry_len = m.image_in.carry_len();
                            if !m.images.sync_inflight(carry_len) {
                                m.image_in.abandon();
                            }
                            batch.lock_or_recover().begin();
                            let mut ev =
                                apply_image_pieces(&mut p, &mut t, &mut m, &mut carry, pieces);
                            let open = m.image_in.carry_len();
                            if !m.images.sync_inflight(open) {
                                m.image_in.abandon();
                            }
                            let replies = std::mem::take(&mut ev.pty_replies);
                            let out = batch.lock_or_recover().finish(
                                ev.clean_claude,
                                ev.status_queries,
                                replies,
                            );
                            let sync = p.sync_timeout().sync_timeout();
                            let log = m.log.as_ref().map(|log| log.sink.clone());
                            drop((p, m, t));
                            if let Some(Err(error)) = log.map(|log| log.flush()) {
                                meta2.lock_or_recover().log = None;
                                reader_logging.store(false, Ordering::Release);
                                let _ =
                                    proxy.send_event(UserEvent::LogFailed(id, error.to_string()));
                            }
                            crate::prof::reader_read(
                                n,
                                got_at - read_at,
                                locked_at - lock_at,
                                locked_at.elapsed(),
                            );
                            (ev, out, sync)
                        };
                        reader_backlog.output(n);
                        if let Some(deadline) = sync_deadline {
                            let _ = sync_tx.send(deadline);
                        }
                        if let Some(txt) = ev.clipboard {
                            let _ = proxy.send_event(UserEvent::ClipboardSet(id, txt));
                        }
                        if let Some(cwd) = ev.cwd {
                            let _ = proxy.send_event(UserEvent::Cwd(id, cwd));
                        }
                        if let Some(ok) = ev.finished {
                            let _ = proxy.send_event(UserEvent::CommandFinished(id, ok));
                        }
                        // One write for the whole read: alacritty's replies,
                        // then Claude mode's Ctrl+L (a redraw that keeps the
                        // conversation), then Bayan's own replies.
                        let mut loop_gone = false;
                        if !out.replies.is_empty()
                            && proxy
                                .send_event(UserEvent::PtyWrite(id, out.replies))
                                .is_err()
                        {
                            loop_gone = true;
                        }
                        // the cockpit's attention signal: once per read,
                        // however many BEL bytes it held
                        if out.bell {
                            let _ = proxy.send_event(UserEvent::Bell(id));
                        }
                        if let Some(title) = out.title {
                            let _ = proxy.send_event(UserEvent::Title(id, title));
                        }
                        if let Some((title, body)) = ev.notify {
                            let _ = proxy.send_event(UserEvent::Notify(id, title, body));
                        }
                        if let Some(p) = ev.progress {
                            let _ = proxy.send_event(UserEvent::Progress(id, p));
                        }
                        if let Some(status) = ev.status {
                            let _ = proxy.send_event(UserEvent::Status(id, status));
                        }
                        if loop_gone
                            || (reader_wake.announce()
                                && proxy.send_event(UserEvent::Wakeup(id)).is_err())
                        {
                            break; // the event loop is gone; still reset below
                        }
                        // a read that filled its room is not a small one
                        if n < room {
                            if let Some(pause) = reads.pause(std::time::Instant::now(), n) {
                                std::thread::sleep(pause);
                            }
                        }
                    }
                }
            }
            // The shell is gone. Drop leaked kitty flags before the pane
            // closes, so a key event racing the exit cannot encode CSI u.
            // This is the session parser, not a new one: a CSI the child
            // already started has to be the machine that sees the pop.
            {
                let mut t = term2.lock();
                let mut m = meta2.lock_or_recover();
                let mut p = parser2.lock_or_recover();
                reset_keyboard_modes(&mut p, &mut t, &mut m);
            }
            let _ = proxy.send_event(UserEvent::Exit(id));
        });

        // `CSI 14 t` is answered from this map. `resize` returns early when
        // the size did not change, so a pane that keeps the size it was
        // spawned with would otherwise never be in it.
        set_text_area_grid(id, size.cols, size.rows);
        Ok(Self {
            wrote_at: std::time::Instant::now(),
            looked: None,
            term,
            meta,
            writer,
            write_error,
            proxy: input_proxy,
            id,
            master,
            child,
            on_kill,
            on_resize,
            shell,
            integration_dir: integration.disarm(),
            parser,
            output_paused,
            logging,
            wake,
            gate: Default::default(),
            backlog,
        })
    }

    /// A pane with no child process. Tests drive the grid and read what
    /// `write` would have sent to the shell.
    #[cfg(test)]
    pub(crate) fn headless(
        size: TermSize,
        proxy: EventLoopProxy<UserEvent>,
        id: u64,
    ) -> (Self, HeadlessWrite) {
        let written = Arc::new((Mutex::new(Vec::new()), std::sync::Condvar::new()));
        let writer =
            crate::pty_writer::PtyWriter::spawn(HeadlessOut(Arc::clone(&written)), |_| {}, |_| {})
                .expect("pty writer thread");
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: size.rows as u16,
                cols: size.cols as u16,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("pty");
        drop(pair.slave);
        let batch = Arc::new(Mutex::new(EventBatch::default()));
        let term = Arc::new(FairMutex::new(Term::new(
            Config {
                scrolling_history: 1_000,
                semantic_escape_chars: word_breaks(),
                ..Config::default()
            },
            &size,
            EventProxy(proxy.clone(), id, batch),
        )));
        let session = Self {
            backlog: crate::pack::Backlog::new(&term),
            term,
            meta: Arc::new(Mutex::new(SessionMeta::default())),
            writer,
            write_error: Arc::new(AtomicBool::new(false)),
            proxy,
            id,
            master: Some(pair.master),
            child: Some(Box::new(IdleChild)),
            on_kill: None,
            on_resize: None,
            shell: String::new(),
            wrote_at: std::time::Instant::now(),
            looked: None,
            parser: Arc::new(Mutex::new(Processor::new())),
            integration_dir: None,
            output_paused: Arc::new(AtomicBool::new(false)),
            logging: Arc::new(AtomicBool::new(false)),
            wake: Default::default(),
            gate: Default::default(),
        };
        (session, HeadlessWrite(written))
    }

    /// The window is about to read this pane for a queued `Wakeup`. In a flood
    /// it reads again every `every` instead of once per read.
    pub fn look(&mut self, now: std::time::Instant, every: std::time::Duration) {
        self.gate.look(&self.wake, now, every);
    }

    /// When a flooding pane is due to be read again.
    pub fn look_again_at(&self) -> Option<std::time::Instant> {
        self.gate.until()
    }

    /// See [`crate::pace::Gate::hurry`].
    pub fn look_sooner(&mut self, now: std::time::Instant, every: std::time::Duration) {
        self.gate.hurry(now, every);
    }

    /// That time has come: is there output to read?
    pub fn look_again(&mut self, now: std::time::Instant, every: std::time::Duration) -> bool {
        self.gate.reopen(&self.wake, now, every)
    }

    /// The command line passed to [`Session::spawn`], for shell-specific quoting.
    pub fn shell(&self) -> &str {
        &self.shell
    }

    /// Fill the pane's frame photograph: grid facts and cells, then meta
    /// facts, under term then meta — the reader's order, held only for the
    /// copy. Shaping and drawing consume the frame without locks.
    /// `cell_px` publishes the cell size to the image store before its
    /// snapshot; `None` (renderer still warming) leaves images untouched.
    pub fn fill_frame(
        &self,
        frame: &mut crate::pane_frame::PaneFrame,
        cell_px: Option<(u32, u32)>,
    ) {
        let t = self.term.lock();
        frame.capture_grid(&t);
        let mut m = self.meta.lock_or_recover();
        fill_meta(&mut m, frame, cell_px);
        let origin = frame.evicted as i64 + frame.history as i64 - frame.display_offset as i64;
        frame.claude_from_grid = m.claude_from_abs.map(|start| start as i64 - origin);
        frame.sticky = if frame.display_offset == 0 || frame.alt_screen {
            None
        } else {
            sticky_command(&m.marks, origin as u64, frame.evicted)
        };
        let input = if m.at_prompt {
            m.prompt_abs.zip(m.prompt_col)
        } else {
            m.unproven_prompt
        };
        frame.input_at = input.map(|(abs, col)| (abs as i64 - origin, col));
    }

    /// Meta facts only, no term lock and no cell copy: the cockpit reads
    /// every tab's focused pane, and a background tab must not pay for a
    /// grid photograph it will not draw. Grid fields stay stale until a
    /// full [`Self::fill_frame`].
    pub fn fill_facts(&self, frame: &mut crate::pane_frame::PaneFrame) {
        let mut m = self.meta.lock_or_recover();
        fill_meta(&mut m, frame, None);
    }

    // ---- test-only raw guards: the scroll-app tests drive the grid
    // directly; production code goes through the intents above ----

    #[cfg(test)]
    pub(crate) fn set_shell_for_test(&mut self, shell: &str) {
        self.shell = shell.to_string();
    }

    #[cfg(test)]
    pub(crate) fn test_term(&self) -> impl std::ops::DerefMut<Target = Term<EventProxy>> + '_ {
        self.term.lock()
    }

    #[cfg(test)]
    pub(crate) fn test_meta(&self) -> std::sync::MutexGuard<'_, SessionMeta> {
        self.meta.lock_or_recover()
    }

    // ---- live queries: one lock each, facts copied out ----

    /// The term mode flags, live. Input paths between frames need the
    /// current value, not the last photograph.
    pub fn mode_flags(&self) -> TermMode {
        *self.term.lock().mode()
    }

    /// The directory a new tab or split should start in.
    pub fn spawn_cwd(&self) -> Option<String> {
        self.meta.lock_or_recover().spawn_cwd()
    }

    /// Its candidates, for a caller that probes them on another thread.
    pub fn cwds(&self) -> Vec<String> {
        self.meta.lock_or_recover().cwds()
    }

    /// The command line currently executing ("" = idle).
    pub fn running_cmd(&self) -> String {
        self.meta.lock_or_recover().running_cmd.clone()
    }

    /// Does the shell run something? (`awake.rs`)
    pub fn work(&self) -> crate::awake::Work {
        self.meta.lock_or_recover().work()
    }

    /// The pane shows a session that was running before it was opened: its old
    /// output does not say whether a command runs, until a new prompt comes.
    pub fn rejoined(&self) {
        self.meta.lock_or_recover().rejoined = true;
    }

    /// The prompt on the screen now is an old one, if the session was rejoined.
    pub fn at_old_prompt(&self) {
        let mut meta = self.meta.lock_or_recover();
        meta.rejoined_at = meta.prompts_drawn;
    }

    /// Something was typed ahead and a prompt is there: does the shell still
    /// run it? Asks Windows at most once in [`LOOK_EVERY`], and believes a no
    /// only the second time, since a shell needs a moment to start a program.
    /// When to call again, `None` if there is nothing to ask.
    pub fn look_ahead(&mut self, now: std::time::Instant) -> Option<std::time::Instant> {
        {
            let meta = self.meta.lock_or_recover();
            let prompt = meta.at_prompt || meta.unproven_prompt.is_some();
            if !meta.queued || !prompt || meta.cmd_pending || meta.cmd_sent {
                self.looked = None;
                return None;
            }
        }
        if let Some((at, _)) = self.looked.filter(|(at, _)| now < *at + LOOK_EVERY) {
            return Some(at + LOOK_EVERY);
        }
        // bash and wsl start themselves again, and would look busy for good
        let asks = matches!(
            crate::suggest::Kind::of(&self.shell),
            Some(crate::suggest::Kind::Cmd | crate::suggest::Kind::PowerShell)
        ) || self.shell.to_ascii_lowercase().contains("pwsh");
        let busy = asks && self.child.is_some() && self.cmd_is_busy();
        if !busy && self.looked.is_some_and(|(_, idle)| idle) {
            self.meta.lock_or_recover().queued = false;
            self.looked = None;
            return None;
        }
        self.looked = Some((now, !busy));
        Some(now + LOOK_EVERY)
    }

    /// The command closing this pane would end ("" = none known). Unlike
    /// [`Self::running_cmd`] it also knows what was typed at a cmd prompt.
    pub fn closing_ends(&self) -> String {
        self.meta.lock_or_recover().closing_ends().to_string()
    }

    /// The SSH destination this pane was launched for. Empty for a local
    /// shell or a `--` command that is not `ssh`.
    pub fn ssh_identity(&self) -> crate::shellintel::Identity {
        crate::shellintel::Identity::from_ssh_command(&self.shell)
    }

    /// What runs at cmd's prompt ("" = nothing, or the shell is not cmd).
    pub fn cmd_runs(&self) -> String {
        self.meta.lock_or_recover().cmd_runs.clone()
    }

    /// The process id of the pane's own shell or program.
    pub fn process_id(&self) -> Option<u32> {
        self.child.as_ref().and_then(|c| c.process_id())
    }

    /// Does something run in this pane's cmd? `true` when nobody can tell.
    pub fn cmd_is_busy(&self) -> bool {
        self.process_id().is_none_or(crate::process::cmd_is_busy)
    }

    /// Is another machine at the other end: an SSH or telnet pane, or an
    /// `ssh` typed in a shell here?
    pub fn is_remote(&self) -> bool {
        let ssh = |line: &str| crate::shellintel::Identity::from_ssh_command(line);
        ssh(&self.shell).host.is_some()
            || ssh(&self.cmd_runs()).host.is_some()
            || ssh(&self.closing_ends()).host.is_some()
            || crate::telnet::pane_target(&self.shell).is_some()
    }

    /// The remote identity when this is an SSH pane, otherwise this machine's
    /// user and host. Environment values are labels only; they are never sent
    /// back to the shell.
    pub fn identity(&self) -> crate::shellintel::Identity {
        let remote = self.ssh_identity();
        if remote.is_empty() {
            crate::shellintel::Identity::local()
        } else {
            remote
        }
    }

    /// Recent finished commands, newest first, deduplicated per host.
    /// Cloned out under the meta lock; the log itself stays bounded in the
    /// reader thread.
    pub fn recent_commands(&self, limit: usize) -> Vec<crate::shellintel::CommandRecord> {
        self.meta
            .lock_or_recover()
            .commands
            .unique_recent(limit)
            .into_iter()
            .cloned()
            .collect()
    }

    /// Pause or resume consumption of this pane's output. Input still works;
    /// only the reader's next PTY read is held.
    pub fn set_output_paused(&self, paused: bool) {
        self.output_paused.store(paused, Ordering::Release);
    }

    pub fn output_paused(&self) -> bool {
        self.output_paused.load(Ordering::Acquire)
    }

    /// The new state after toggling [`Self::set_output_paused`].
    pub fn toggle_output_paused(&self) -> bool {
        let paused = !self.output_paused();
        self.set_output_paused(paused);
        paused
    }

    pub fn logging(&self) -> bool {
        self.logging.load(Ordering::Acquire)
    }

    /// The file this pane is being written to right now.
    pub fn log_path(&self) -> Option<std::path::PathBuf> {
        let meta = self.meta.lock_or_recover();
        meta.log.as_ref().map(|log| log.path.clone())
    }

    /// Start writing this pane's output to a new file in `dir`.
    pub fn start_log(&self, dir: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
        let t = self.term.lock();
        let mut m = self.meta.lock_or_recover();
        let log = crate::pane_log::PaneLog::start(dir, t.primary_grid(), m.evicted)?;
        let path = log.path.clone();
        m.log = Some(log);
        self.logging.store(true, Ordering::Release);
        Ok(path)
    }

    /// Write what is still on the screen and close the file.
    pub fn stop_log(&self) -> std::io::Result<Option<std::path::PathBuf>> {
        let log = {
            let t = self.term.lock();
            let mut m = self.meta.lock_or_recover();
            let Some(mut log) = m.log.take() else {
                return Ok(None);
            };
            self.logging.store(false, Ordering::Release);
            log.finish(t.primary_grid(), m.evicted, logged_claude(&m));
            log
        };
        log.sink.flush()?;
        Ok(Some(log.path))
    }

    /// The last OSC-reported working directory.
    pub fn cwd(&self) -> Option<String> {
        self.meta.lock_or_recover().cwd.clone()
    }

    /// The pane's reorder toggle, when the user set one.
    pub fn bidi_reorder(&self) -> Option<crate::bidi_ctl::BidiReorder> {
        self.meta.lock_or_recover().bidi_reorder
    }

    /// Idle at an interactive prompt (OSC 133 B seen, no command running).
    pub fn at_prompt(&self) -> bool {
        self.meta.lock_or_recover().at_prompt
    }

    /// Arrow keys for a click on this pane's prompt row, or `None` when the
    /// click is not on that row or a command is running. The caller decides
    /// whether the feature is enabled; this never writes to the PTY itself.
    pub fn prompt_click_target(&self, viewport_row: i32, column: usize) -> Option<Vec<u8>> {
        if !self.at_prompt() {
            return None;
        }
        let term = self.term.lock();
        let point = term.grid().cursor.point;
        let row = point.line.0 + term.grid().display_offset() as i32;
        (row == viewport_row).then(|| prompt_arrow_keys(point.column.0, column))
    }

    /// The exit code of a pane whose output has ended, or `None` for one with
    /// no process here (mux, telnet). The console lets go of the pipe a
    /// moment before the process is gone, so this waits for it, briefly.
    pub fn exit_code(&mut self) -> Option<u32> {
        let child = self.child.as_mut()?;
        for _ in 0..50 {
            if let Some(status) = child.try_wait().ok()? {
                return Some(status.exit_code());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }

    /// Write a line of Bayan's own under what an ended program left.
    pub fn note(&mut self, line: &str) {
        self.reset_modes();
        self.feed_local(format!("\r\n\x1b[0;2m{line}\x1b[0m\x1b[?25l").as_bytes());
    }

    /// The cursor's own line as text. A password prompt sits here without
    /// a trailing newline, so `output_text_since` (completed lines only)
    /// never returns it; the password lock reads it instead.
    pub fn cursor_line_text(&self) -> String {
        let t = self.term.lock();
        let last = Column(t.columns().saturating_sub(1));
        crate::copyclean::cells_to_string(&t, t.grid().cursor.point.line, Column(0), last)
    }

    /// Terminate the shell (closing a tab must not leave orphans).
    /// A mux pane's hook runs once; detach disarms it first so this does
    /// not kill the server-side process.
    pub fn kill(&mut self) {
        // the pane is closing: there is nowhere left to report a failure
        let _ = self.stop_log();
        // A paused reader must be released or it would never observe the
        // child's exit and finish the session thread.
        self.output_paused.store(false, Ordering::Release);
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
        }
        if let Some(hook) = self.on_kill.take() {
            hook();
        }
    }

    /// Clear the current screen's keyboard-mode stack (Ctrl+Shift+K, a
    /// rebindable chord). Shell exit and `OSC 133;A` call
    /// [`reset_keyboard_modes`] on the reader thread, with this same parser.
    pub fn reset_keyboard(&mut self) {
        let mut t = self.term.lock();
        let mut m = self.meta.lock_or_recover();
        let mut parser = self.parser.lock_or_recover();
        reset_keyboard_modes(&mut parser, &mut t, &mut m);
    }

    fn feed_local(&mut self, bytes: &[u8]) {
        let mut t = self.term.lock();
        let mut m = self.meta.lock_or_recover();
        let mut parser = self.parser.lock_or_recover();
        feed_local(&mut parser, &mut t, &mut m, bytes);
    }

    /// Drop this pane's saved lines. The screen stays. On the alternate
    /// screen there is no history to drop and the primary one is untouched.
    pub fn clear_scrollback(&mut self) {
        self.feed_local(CLEAR_SCROLLBACK);
    }

    /// Undo the modes a crashed program left on: [`MODE_RESET`] and the
    /// kitty keyboard stack.
    pub fn reset_modes(&mut self) {
        self.reset_keyboard();
        self.feed_local(MODE_RESET);
    }

    pub fn write(&mut self, bytes: &[u8]) {
        self.wrote_at = std::time::Instant::now();
        if let Err(error) = self.writer.try_write(bytes) {
            if first_report(&self.write_error) {
                let _ = self
                    .proxy
                    .send_event(UserEvent::PtyWriteFailed(self.id, error.to_string()));
            }
        }
    }

    /// The window has shown the last `PtyWriteFailed`; the next failure
    /// may post again.
    pub fn write_error_shown(&self) {
        self.write_error.store(false, Ordering::Release);
    }

    pub fn resize(&mut self, size: TermSize) {
        let reflow = {
            let t = self.term.lock();
            match column_reflow(t.columns(), t.screen_lines(), size) {
                None => return,
                Some(reflow) => reflow,
            }
        };
        // Drop the term lock before meta. A column change reflows rows, so
        // SCP stamps and image anchors no longer name the text they were
        // written on. The text-area map is taken after both: a query on the
        // reader already holds the term lock and then that map.
        {
            let mut t = self.term.lock();
            let mut m = self.meta.lock_or_recover();
            let evicted = m.evicted;
            let place = m
                .log
                .as_ref()
                .map(|log| log.before_resize(t.primary_grid(), evicted));
            let places = crate::row_places::Places::before(&mut m, t.primary_grid(), reflow);
            t.resize(size);
            places.after(&mut m, t.primary_grid());
            if let (Some(log), Some(place)) = (m.log.as_mut(), place) {
                log.after_resize(t.primary_grid(), evicted, place);
            }
        }
        self.backlog.resized();
        if reflow {
            after_resize(&mut self.meta.lock_or_recover());
        }
        set_text_area_grid(self.id, size.cols, size.rows);
        // The console host asks where the cursor is after every resize and moves
        // its own there, so it must not ask a screen that has the old size.
        if let Some(master) = &self.master {
            let _ = master.resize(PtySize {
                rows: size.rows as u16,
                cols: size.cols as u16,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
        if let Some(hook) = &self.on_resize {
            hook(size.cols as u16, size.rows as u16);
        }
    }
}

/// `None` when the size is unchanged. `Some(true)` when the column count
/// changes and rows will reflow. `Some(false)` when only the row count changes.
pub(crate) fn column_reflow(old_cols: usize, old_rows: usize, size: TermSize) -> Option<bool> {
    if old_cols == size.cols && old_rows == size.rows {
        None
    } else {
        Some(old_cols != size.cols)
    }
}

/// A column change reflows rows, so SCP stamps and image anchors no longer
/// name the text they were written on.
pub(crate) fn after_resize(meta: &mut SessionMeta) {
    meta.bidi_mut().on_resize();
    meta.images.on_resize();
}

/// How often [`Session::look_ahead`] may list the processes.
const LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// Is there more after the first Enter of this write?
pub(crate) fn several_lines(bytes: &[u8]) -> bool {
    let end = bytes.iter().rposition(|&b| b == b'\r').unwrap_or(0);
    bytes[..end].contains(&b'\r')
}

/// Does this write submit the line at the prompt? A carriage return does —
/// unless it sits inside a bracketed paste, where the shell treats the whole
/// payload as typed text and runs nothing: capturing there read whatever was
/// on the prompt line as a "running command" (a spurious close-guard prompt,
/// or a stale name feeding Claude-mode detection).
pub(crate) fn submits_a_command(bytes: &[u8]) -> bool {
    bytes.contains(&b'\r') && !bytes.starts_with(b"\x1b[200~")
}

/// The historical paste confirm-card character limit. `config.paste_warn_chars`
/// overrides it; absent keeps this.
pub const DEFAULT_PASTE_WARN_CHARS: usize = 2000;

/// Why a paste or a drop is held for the confirm card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteRisk {
    /// CR, LF, CRLF, NEL, U+2028, or U+2029.
    Enter,
    /// A control, a C1 byte, or a bidi / zero-width spoof.
    Control,
    EnterAndControl,
    /// More than 2000 characters.
    TooLong,
    /// The shell has not reported OSC 133 B. Used by drag-drop, not by the guard.
    NotAtPrompt,
    /// The focused program is on the alternate screen (vim, less).
    AltScreen,
}

impl PasteRisk {
    /// Card copy. Arabic, matching the rest of the confirm UI.
    pub fn label(self) -> &'static str {
        match self {
            PasteRisk::Enter => crate::lang::tr("يحتوي على Enter", "Contains Enter"),
            PasteRisk::Control => {
                crate::lang::tr("يحتوي على أحرف تحكم", "Contains control characters")
            }
            PasteRisk::EnterAndControl => crate::lang::tr(
                "يحتوي على Enter وأحرف تحكم",
                "Contains Enter and control characters",
            ),
            PasteRisk::TooLong => crate::lang::tr("النص أطول من الحد", "Text is over the limit"),
            PasteRisk::NotAtPrompt => crate::lang::tr("ليس في موجّه الأوامر", "Not at the prompt"),
            PasteRisk::AltScreen => crate::lang::tr(
                "البرنامج في وضع الشاشة الكاملة",
                "A full-screen program is running",
            ),
        }
    }
}

/// Counts and the reason, when confirmation is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasteGuard {
    pub lines: usize,
    pub chars: usize,
    pub risk: PasteRisk,
}

/// Multi-line / huge pastes can execute commands on arrival (EasyTer's paste
/// protection). `Some` when confirmation is due.
///
/// CR is Enter on ConPTY, and the default PowerShell is started `-NoProfile`
/// so PSReadLine never turns bracketed paste on. LF-only detection let a
/// clipboard of `command\r` run on paste. Line breaks are CR, LF, CRLF, NEL,
/// U+2028 and U+2029. Any other control except a tab takes the same confirm
/// path (ESC would otherwise smuggle a sequence), and so do the bidi
/// overrides U+202A..=U+202E and the isolates U+2066..=U+2069, plus the
/// zero-width characters U+200B, U+FEFF, and U+2060 — none of those are
/// `is_control`, and a raw RLO in the card would spoof the preview. LRM
/// (U+200E), RLM (U+200F), and ALM (U+061C) do not confirm: Arabic copied
/// from the web is full of them. The size cap counts characters: a line of
/// Arabic is not "huge" because UTF-8 uses two bytes.
///
/// Bracketed paste is intentionally not forced from our side. The guard runs
/// first either way; injecting `\x1b[?2004h` into a host that does not
/// understand the wrappers would type the wrappers into the prompt.
pub fn needs_paste_guard(text: &str) -> Option<PasteGuard> {
    needs_paste_guard_with_limit(text, DEFAULT_PASTE_WARN_CHARS)
}

/// [`needs_paste_guard`] with a configurable `TooLong` character limit.
/// `limit` is the inclusive ceiling: a paste of exactly `limit` characters
/// is quiet, `limit + 1` confirms. Line breaks and controls confirm at any
/// length, whatever the limit says.
pub fn needs_paste_guard_with_limit(text: &str, limit: usize) -> Option<PasteGuard> {
    let mut breaks = 0usize;
    let mut ends_with_break = false;
    let mut saw_break = false;
    let mut saw_control = false;
    let mut chars = 0usize;
    let mut iter = text.chars().peekable();
    while let Some(c) = iter.next() {
        chars += 1;
        if c == '\r' {
            breaks += 1;
            ends_with_break = true;
            saw_break = true;
            if iter.peek() == Some(&'\n') {
                iter.next();
                chars += 1;
            }
            continue;
        }
        if is_line_break(c) {
            breaks += 1;
            ends_with_break = true;
            saw_break = true;
            continue;
        }
        ends_with_break = false;
        if c != '\t' && (c.is_control() || is_paste_spoof(c)) {
            saw_control = true;
        }
    }
    if saw_break || saw_control || chars > limit {
        let lines = breaks + usize::from(!ends_with_break);
        let risk = if saw_break && saw_control {
            PasteRisk::EnterAndControl
        } else if saw_break {
            PasteRisk::Enter
        } else if saw_control {
            PasteRisk::Control
        } else {
            PasteRisk::TooLong
        };
        Some(PasteGuard { lines, chars, risk })
    } else {
        None
    }
}

/// LF, NEL, line separator, paragraph separator. CR is handled by the caller
/// so a following LF can be swallowed as one CRLF.
fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\u{0085}' | '\u{2028}' | '\u{2029}')
}

/// Format characters that reorder or hide text. They are not controls, so
/// `is_control` misses them, and a confirm card that draws them raw can be
/// made to say the opposite of the bytes that would be sent.
///
/// LRM, RLM, and ALM are not in this set: a paste of ordinary Arabic should
/// not stop for them. A dropped filename still confirms on those marks; see
/// [`drop_needs_confirm`]. ZWJ (U+200D) and ZWNJ (U+200C) stay allowed either
/// way: Arabic and Persian need them.
fn is_paste_spoof(c: char) -> bool {
    paste_spoof_label(c).is_some() && !is_bidi_mark(c)
}

/// Marks that Arabic text from the web carries constantly. Not a paste
/// trigger. Still a confirm on a dropped filename, where one mark can hide
/// the rest of the name.
fn is_bidi_mark(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}')
}

/// A character that shows nothing, or changes the order of what is shown.
pub(crate) fn is_invisible(c: char) -> bool {
    paste_spoof_label(c).is_some()
}

fn paste_spoof_label(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{061C}' => "<ALM>",
        '\u{200B}' => "<ZWSP>",
        '\u{200E}' => "<LRM>",
        '\u{200F}' => "<RLM>",
        '\u{202A}' => "<LRE>",
        '\u{202B}' => "<RLE>",
        '\u{202C}' => "<PDF>",
        '\u{202D}' => "<LRO>",
        '\u{202E}' => "<RLO>",
        '\u{2060}' => "<WJ>",
        '\u{2066}' => "<LRI>",
        '\u{2067}' => "<RLI>",
        '\u{2068}' => "<FSI>",
        '\u{2069}' => "<PDI>",
        '\u{FEFF}' => "<BOM>",
        _ => return None,
    })
}

/// Which quoting rules a spawned command line needs. Unknown programs follow
/// PowerShell, because that is the shell Bayan starts when nothing else matches.
/// PowerShell single-quote characters. U+2018..=U+201B are quotes too: a
/// dropped file named `a’;calc;’.txt` otherwise runs `calc`.
fn is_powershell_single_quote(c: char) -> bool {
    matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}')
}

/// Double every PowerShell single quote, ASCII and smart. Shared by drop
/// quoting and the oh-my-posh `--config '…'` argument, which is the same literal.
pub(crate) fn powershell_escape_single(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if is_powershell_single_quote(c) {
            out.push(c);
            out.push(c);
        } else {
            out.push(c);
        }
    }
    out
}

/// Fish single quotes are literal except `\'` and `\\`. Escape `\` first,
/// then `'`. The other order turns `C:\d\';calc;#.txt` into
/// `'C:\d\\';calc;#.txt'`: fish collapses `\\` to one backslash, the quote
/// closes, and `;calc` runs. A doubled trailing backslash also keeps a drive
/// root (`C:\`) from escaping the closer, so the path is not rewritten to `C:\.`.
fn quote_fish(p: &str) -> String {
    p.replace('\\', r"\\").replace('\'', r"\'")
}

/// Nushell raw string. The hash run is one longer than any `'#…` already in
/// the path, so the content cannot close the literal.
fn quote_nu(p: &str) -> String {
    let mut n = 1usize;
    while p.contains(&format!("'{}", "#".repeat(n))) {
        n += 1;
    }
    let h = "#".repeat(n);
    format!("r{h}'{p}'{h}")
}

/// A file dropped onto a pane, quoted as a literal for `shell`, plus a trailing
/// space. `None` when the path contains a control character (or, for cmd, a
/// character that expands inside quotes) — those are not typed at all.
///
/// PowerShell single quotes are literal except for `'` — and the smart
/// quotes U+2018..=U+201B, which PowerShell treats as `'` too. Each is
/// doubled. cmd double quotes stop `&` from being a separator, but `%` and
/// `!` still expand, so a name containing either is refused. Git Bash and
/// WSL take POSIX single quotes (`'` → `'\''`). fish doubles `\` and then
/// escapes `'`. nushell takes a raw string (`r#'…'#`). `git-bash.exe` is
/// bash, not PowerShell.
pub fn dropped_path_arg(path: &std::path::Path, shell: &str) -> Option<String> {
    let raw = path.to_string_lossy();
    if raw.chars().any(|c| c.is_control()) {
        return None;
    }
    let mut p = raw.replace('/', "\\");
    if p.is_empty() {
        return None;
    }
    if p.len() > 3 && p.ends_with('\\') {
        p.pop();
    }
    let quoted = match crate::shellint::shell_family(shell) {
        crate::shellint::ShellFamily::PowerShell => format!("'{}'", powershell_escape_single(&p)),
        crate::shellint::ShellFamily::Posix => format!("'{}'", p.replace('\'', r"'\''")),
        crate::shellint::ShellFamily::Fish => format!("'{}'", quote_fish(&p)),
        crate::shellint::ShellFamily::Nu => quote_nu(&p),
        crate::shellint::ShellFamily::Cmd => {
            // `%VAR%` and delayed-expansion `!VAR!` survive double quotes.
            // `"` cannot occur in a Windows filename; if it did, it would
            // close the quotes. Refuse rather than hand the shell a breakout.
            if p.chars().any(|c| matches!(c, '%' | '!' | '"')) {
                return None;
            }
            // A trailing backslash escapes cmd's closing quote. Longer paths
            // already lost that slash. A drive root (`C:\`) is the one we
            // keep, and `C:\.` is the same directory without the escape.
            if p.ends_with('\\') {
                format!("\"{p}.\"")
            } else {
                format!("\"{p}\"")
            }
        }
    };
    Some(format!("{quoted} "))
}

/// Prepare clipboard text for the PTY.
///
/// Line breaks become one carriage return (CRLF is one Enter). Tab stays.
/// Every other C0 (including every ESC), DEL, and every C1 byte is removed,
/// and so are the bidi overrides and zero-width characters the confirm card
/// flags. A single `.replace("\x1b[201~")` is not enough: `\x1b[20\x1b[201~1~`
/// still contains an ESC after that pass, and the wrapped paste ends early.
/// Stripping the controls leaves `[20[201~1~`, which cannot close the bracket.
///
/// Bracketed paste then wraps the stripped body. The guard still runs first;
/// this function is what a confirmed paste, and a drop into a program that
/// asked for bracketed paste, actually writes.
pub fn normalize_paste(text: &str, bracketed: bool) -> String {
    let mut body = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            body.push('\r');
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            continue;
        }
        if is_line_break(c) {
            body.push('\r');
            continue;
        }
        if c == '\t' {
            body.push('\t');
            continue;
        }
        if c.is_control() || is_paste_spoof(c) {
            continue;
        }
        body.push(c);
    }
    if bracketed {
        format!("\x1b[200~{body}\x1b[201~")
    } else {
        body
    }
}

/// A drop is typed straight in only at a cooked shell prompt whose text does
/// not itself need the paste guard. The alternate screen (vim, less), a shell
/// that has not reported OSC 133 B (cmd inside PowerShell never does), and a
/// name containing a bidi override, a zero-width character, or a directional
/// mark (LRM, RLM, ALM) go through the confirm card. Those marks do not
/// raise the card for a paste. In a filename they still do: quoting keeps
/// them, and they can hide the rest of the name.
/// Arrow keys that move a shell cursor from `current` to `target`. Empty
/// when they are equal. The count is capped so a corrupted click column can
/// never allocate or send an unbounded sequence.
pub fn prompt_arrow_keys(current: usize, target: usize) -> Vec<u8> {
    let (sequence, count) = if target < current {
        (b"\x1b[D".as_slice(), current - target)
    } else {
        (b"\x1b[C".as_slice(), target - current)
    };
    let count = count.min(4096);
    let mut out = Vec::with_capacity(count * sequence.len());
    for _ in 0..count {
        out.extend_from_slice(sequence);
    }
    out
}

/// Whether a dropped path needs the confirm card. `limit` is the paste
/// character ceiling (`config.paste_warn_chars`); alt-screen, not-at-prompt
/// and bidi marks confirm regardless of it.
pub fn drop_needs_confirm(alt_screen: bool, at_prompt: bool, text: &str, limit: usize) -> bool {
    alt_screen
        || !at_prompt
        || needs_paste_guard_with_limit(text, limit).is_some()
        || text.chars().any(is_bidi_mark)
}

/// The confirm card's one-line preview. Controls become the visible pictures
/// (␍ ␛ ␊ ␉); bidi overrides and zero-width characters become ASCII markers
/// so the card cannot be reordered by the text it is asking about.
pub fn paste_preview(text: &str, max_chars: usize) -> String {
    crate::link::preview_with(text, max_chars, |c| {
        c.is_control() || paste_spoof_label(c).is_some()
    })
}

/// Escape a literal so RegexSearch treats it verbatim (search is literal
/// text, not regex, from the user's point of view).
pub fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for c in s.chars() {
        if r"\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
#[path = "reader_fuzz.rs"]
mod reader_fuzz;

#[cfg(test)]
#[path = "vt_rules.rs"]
mod vt_rules;

#[cfg(all(test, unix))]
#[path = "vt_host.rs"]
mod vt_host;

#[cfg(test)]
mod tests;

/// Throughput and memory probes. `#[ignore]`d: they feed hundreds of MB and
/// mean something only in release. Run them with
/// `cargo test --release -- --ignored measure_ --nocapture --test-threads=1`.
/// They print `PROBE` lines and assert only what must hold on any machine.
#[cfg(test)]
pub(crate) mod measure_probes;

#[cfg(test)]
mod cluster_tests;
