//! PTY session + terminal state: ConPTY via portable-pty, VT emulation via
//! alacritty_terminal. Mirrors EasyTer's proven architecture: a reader thread
//! feeds the emulator behind a mutex and nudges the UI thread to repaint.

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
    /// The row up to which the output was looked through for triggers and
    /// build issues: the cursor's own, whose line may still grow.
    pub read_to: u64,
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
    CLAUDE_FOLLOW_OFF.store(off, Ordering::Relaxed);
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

/// What one PTY read hands the window thread: at most one bell and one
/// reply write, however many BEL bytes and queries the read held.
#[derive(Debug, Default)]
pub(crate) struct ChunkOutput {
    pub bell: bool,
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

/// The renderer that is about to paint publishes its colours here.
pub fn set_query_colors(colors: QueryColors) {
    *QUERY_COLORS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(colors);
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

    /// Does something run in this pane's cmd? `true` when nobody can tell.
    pub fn cmd_is_busy(&self) -> bool {
        let pid = self.child.as_ref().and_then(|c| c.process_id());
        pid.is_none_or(crate::process::cmd_is_busy)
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

    /// The native selection, cloned.
    pub fn selection(&self) -> Option<Selection> {
        self.term.lock().selection.clone()
    }

    /// Live viewport facts: scrollbar geometry, output following, page steps.
    pub fn scroll_facts(&self) -> ScrollFacts {
        let t = self.term.lock();
        ScrollFacts {
            rows: t.screen_lines(),
            history: t.grid().history_size() as u64,
            offset: t.grid().display_offset() as u64,
            alt: t.mode().contains(TermMode::ALT_SCREEN),
        }
    }

    /// The Claude-policy and hit-test facts, live.
    pub fn claude_facts(&self) -> ClaudeFacts {
        let term_alt = self.term.lock().mode().contains(TermMode::ALT_SCREEN);
        let m = self.meta.lock_or_recover();
        ClaudeFacts {
            bidi: m.bidi.clone(),
            running: !m.running_cmd.is_empty(),
            claude: m.claude_running(),
            bidi_reorder: m.bidi_reorder,
            tracked_alt: m.alt_track.on(),
            evicted: m.evicted,
            claude_from_abs: m.claude_from_abs,
            term_alt,
        }
    }

    // ---- intents: the lock lives here, callers send plain data ----

    /// History lines are stored as bytes and leave their cells behind when
    /// something reads them. Called under the lock by whatever reads or shows
    /// more of the history than output does, so the packer takes them back.
    fn history_read(&self, t: &mut Term<EventProxy>) {
        t.grid_mut().history_was_read();
        self.backlog.output(0);
    }

    /// Scroll by whole lines (positive = toward older history).
    pub fn scroll_display_by(&self, lines: i32) {
        let mut t = self.term.lock();
        t.scroll_display(Scroll::Delta(lines));
        self.history_read(&mut t);
    }

    /// Scroll to a whole-line offset (thumb drag): clamped to history,
    /// atomic read–compare–apply, returns whether the view moved.
    pub fn scroll_display_to(&self, offset: usize) -> bool {
        let mut t = self.term.lock();
        let cur = t.grid().display_offset();
        let history = t.grid().history_size();
        let next = offset.min(history);
        if next == cur {
            false
        } else {
            t.scroll_display(Scroll::Delta(next as i32 - cur as i32));
            self.history_read(&mut t);
            true
        }
    }

    /// Press-start a selection at a viewport cell; returns the grid point.
    pub fn start_selection(
        &self,
        ty: alacritty_terminal::selection::SelectionType,
        row: i32,
        col: usize,
        side: alacritty_terminal::index::Side,
    ) -> alacritty_terminal::index::Point {
        let mut t = self.term.lock();
        let off = t.grid().display_offset() as i32;
        let point = alacritty_terminal::index::Point::new(
            alacritty_terminal::index::Line(crate::scroll::grid_line(row, off)),
            Column(col),
        );
        t.selection = Some(Selection::new(ty, point, side));
        point
    }

    /// Drag-extend the selection at a viewport cell. The visual mapping
    /// needs the renderer's frame maps and the live grid atomically, so
    /// the renderer is passed in; the lock stays here.
    pub fn extend_selection_drag(
        &self,
        row: i32,
        col: usize,
        side: alacritty_terminal::index::Side,
        drag: Option<DragLayout<'_>>,
    ) -> Option<(Selection, crate::render::VisualSelection)> {
        let mut t = self.term.lock();
        let off = t.grid().display_offset() as i32;
        let point = alacritty_terminal::index::Point::new(
            alacritty_terminal::index::Line(crate::scroll::grid_line(row, off)),
            Column(col),
        );
        if let Some(sel) = t.selection.as_mut() {
            sel.update(point, side);
        }
        drag.and_then(|((renderer, rect), anchor)| {
            let visual = renderer.mouse_drag_cells(rect, &t, anchor, (point, side))?;
            Some((t.selection.clone()?, visual))
        })
    }

    /// Typing snaps the viewport to the bottom and drops the selection.
    pub fn snap_to_bottom(&self) {
        let mut t = self.term.lock();
        t.selection = None;
        t.scroll_display(Scroll::Bottom);
    }

    /// A program mouse press drops the native selection.
    pub fn clear_selection(&self) {
        self.term.lock().selection = None;
    }

    /// Take-and-clear the RIS flag: one PTY read contained `ESC c`.
    pub fn take_ris(&self) -> bool {
        let mut m = self.meta.lock_or_recover();
        let saw = m.saw_ris;
        m.saw_ris = false;
        saw
    }

    /// Re-apply image limits after a config reload.
    pub fn apply_image_limits(&self, limits: crate::images::ImageLimits) {
        self.meta.lock_or_recover().apply_image_limits(limits);
    }

    /// Cycle the pane's reorder toggle: full → alt-screen off → off.
    /// The config mode is the default for a pane never toggled.
    pub fn cycle_bidi_reorder(&self, config_mode: crate::bidi_ctl::BidiReorder) {
        let mut m = self.meta.lock_or_recover();
        let next = m.bidi_reorder.unwrap_or(config_mode).cycle();
        m.bidi_reorder = Some(next);
    }

    /// Scroll to the previous (dir<0) or next command prompt (OSC 133
    /// marks). Marks and evictions stay behind the seam; term then meta,
    /// the reader's order.
    pub fn jump_to_command(&self, dir: i32) {
        let mut t = self.term.lock();
        let hist = t.grid().history_size();
        let off = t.grid().display_offset();
        let marks: Vec<usize> = {
            let m = self.meta.lock_or_recover();
            m.marks
                .iter()
                .filter(|c| c.abs >= m.evicted)
                .map(|c| (c.abs - m.evicted) as usize)
                .collect()
        };
        if let Some(new_off) = crate::scroll::jump_offset(&marks, hist, off, dir) {
            t.scroll_display(Scroll::Delta(new_off as i32 - off as i32));
            self.history_read(&mut t);
        }
    }

    /// Bring global row `abs` to the top of the view, or as near as the
    /// scrollback allows.
    pub fn scroll_to_abs(&self, abs: u64) {
        let evicted = self.meta.lock_or_recover().evicted;
        let row = abs.saturating_sub(evicted) as usize;
        let history = self.term.lock().grid().history_size();
        self.scroll_display_to(history.saturating_sub(row));
    }

    /// The selection's text for the clipboard: the validated visual range
    /// when one is current, else the raw selection cleaned. `clear` drops
    /// the native selection afterwards. One lock, so the text matches the
    /// range it was read from.
    pub fn copy_text(
        &self,
        visual_snapshot: Option<&(Selection, crate::render::VisualSelection)>,
        clean: bool,
        claude: bool,
        clear: bool,
    ) -> Option<String> {
        let mut t = self.term.lock();
        let visual = crate::render::validated_visual(t.selection.as_ref(), visual_snapshot);
        let text = match visual {
            Some(selection) => Some(crate::copyclean::visual_selection_text(
                &t, selection, clean,
            )),
            None => t.selection_to_string().map(|raw| {
                let rows = crate::copyclean::selection_rows(&t);
                crate::copyclean::clipboard_text(&raw, &rows, clean, claude)
            }),
        };
        if clear {
            t.selection = None;
        }
        self.history_read(&mut t);
        text
    }

    /// The search seed from the current selection: the visual range's text
    /// when one is current (no Claude restore), else the raw selection text
    /// (restore applies).
    pub fn selection_seed(
        &self,
        visual_snapshot: Option<&(Selection, crate::render::VisualSelection)>,
    ) -> (Option<String>, bool) {
        let mut t = self.term.lock();
        let seed = match crate::render::validated_visual(t.selection.as_ref(), visual_snapshot) {
            Some(visual) => (
                Some(crate::copyclean::visual_selection_text(&t, visual, false)),
                false,
            ),
            None => (t.selection_to_string(), true),
        };
        self.history_read(&mut t);
        seed
    }

    /// The grid lines of what the last finished command printed, first and
    /// last, and what to add to one for its row in the whole history. `None`
    /// while a full-screen program covers them.
    fn last_output_rows(&self, t: &Term<EventProxy>) -> Option<(i32, i32, i64)> {
        if t.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let m = self.meta.lock_or_recover();
        let prompt = m
            .unproven_prompt
            .map(|(abs, _)| line_start_abs(t, m.evicted, abs));
        let (start, end) = last_output_range(&m.marks, prompt)?;
        let history = t.grid().history_size() as u64;
        let (first, mut last) =
            crate::output_lines(start, end, m.evicted, history, t.screen_lines())?;
        // cmd leaves an empty line before its prompt
        while last > first && text_of_grid_line(t, alacritty_terminal::index::Line(last)).is_empty()
        {
            last -= 1;
        }
        Some((first, last, (m.evicted + history) as i64))
    }

    /// The last `max` lines of that output, each with its row in the whole
    /// history. A line the pane had to wrap is one line.
    pub fn last_output(&self, max: usize) -> Vec<(u64, String)> {
        let mut t = self.term.lock();
        let Some((first, last, base)) = self.last_output_rows(&t) else {
            return Vec::new();
        };
        use alacritty_terminal::index::{Line, Point};
        let mut lines: Vec<(u64, String)> = Vec::new();
        // from the newest up: the first line listed is a whole one too
        let (mut low, last_column) = (last, t.last_column());
        while low >= first && lines.len() < max {
            let mut top = low;
            while top > first && t.grid()[Line(top - 1)].wrap_end().is_some() {
                top -= 1;
            }
            // read as a selection is: tabs, marks on letters, blanks at a wrap
            let (from, to) = (
                Point::new(Line(top), Column(0)),
                Point::new(Line(low), last_column),
            );
            let text = t.bounds_to_string(from, to).trim_end().to_string();
            lines.push(((base + top as i64) as u64, text));
            low = top - 1;
        }
        lines.reverse();
        self.history_read(&mut t);
        lines
    }

    /// Select what the last finished command printed, read between its OSC
    /// 133 marks. False without shell integration or a finished command.
    pub fn select_last_output(&self) -> bool {
        let mut t = self.term.lock();
        let Some((first, last, _)) = self.last_output_rows(&t) else {
            return false;
        };
        let mut sel = Selection::new(
            alacritty_terminal::selection::SelectionType::Lines,
            alacritty_terminal::index::Point::new(
                alacritty_terminal::index::Line(first),
                Column(0),
            ),
            alacritty_terminal::index::Side::Left,
        );
        sel.update(
            alacritty_terminal::index::Point::new(alacritty_terminal::index::Line(last), Column(0)),
            alacritty_terminal::index::Side::Right,
        );
        t.selection = Some(sel);
        true
    }

    /// Select the whole retained buffer: every scrollback line plus the live
    /// screen. The copy path then reads it exactly like any drag selection,
    /// including `copy.clean`.
    pub fn select_all(&self) {
        select_all_term(&mut self.term.lock());
    }

    /// The whole scrollback as text, for the export file.
    pub fn history_text(&self, claude: bool) -> String {
        let mut t = self.term.lock();
        let text = crate::copyclean::history_text(&t, claude);
        self.history_read(&mut t);
        text
    }

    /// The same export with a per-line Unix timestamp (`seconds.millis`).
    /// Lines received before timestamping started, or restored by a mux, use
    /// `-` rather than inventing a time.
    pub fn history_text_with_times(&self, claude: bool) -> String {
        let mut t = self.term.lock();
        let text = crate::copyclean::history_text(&t, claude);
        // a line of the text can take several rows, and its time is the first's
        let grid = t.grid();
        let first = -(grid.history_size() as i32);
        let wraps = |row| crate::copyclean::row_wraps(grid, alacritty_terminal::index::Line(row));
        let starts: Vec<u64> = (first..t.screen_lines() as i32)
            .filter(|&row| row == first || !wraps(row - 1))
            .map(|row| (row - first) as u64)
            .collect();
        let meta = self.meta.lock_or_recover();
        self.history_read(&mut t);
        let mut out = String::with_capacity(text.len() + text.lines().count() * 16);
        for (line, row) in text.lines().zip(starts) {
            let abs = meta.evicted.saturating_add(row);
            let stamp = meta.line_times.get(abs).map_or_else(
                || "-".to_string(),
                |time| {
                    let age = time
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default();
                    format!("{}.{:03}", age.as_secs(), age.subsec_millis())
                },
            );
            out.push_str(&format!("[{stamp}] {line}\n"));
        }
        out
    }

    /// What the pane shows already, such as a session a mux gives back, is not
    /// new output.
    pub fn skip_output(&self) {
        self.new_output();
    }

    /// The whole lines that came since the last call. Output triggers and
    /// build issues match this, so both see every line once.
    pub fn new_output(&self) -> String {
        let t = self.term.lock();
        new_output(&t, &mut self.meta.lock_or_recover())
    }

    /// The last `rows` lines down to the cursor, as text.
    pub fn last_lines(&self, rows: i32) -> String {
        let t = self.term.lock();
        let cursor = t.grid().cursor.point.line.0;
        let mut text = whole_lines(&t, cursor - rows, cursor);
        let last = Column(t.columns().saturating_sub(1));
        text.push_str(&crate::copyclean::cells_to_string(
            &t,
            t.grid().cursor.point.line,
            Column(0),
            last,
        ));
        text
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

    /// Link spans across the viewport, for the palette (capped at 500).
    pub fn palette_links(&self) -> Vec<crate::link::LinkSpan> {
        let t = self.term.lock();
        (0..t.screen_lines())
            .flat_map(|row| crate::link::picks_on_viewport(&t, row as i32))
            .filter_map(|pick| pick.link)
            .take(500)
            .collect()
    }

    /// Link spans on one viewport row (hover/underline cache miss).
    pub fn viewport_links(&self, vrow: i32) -> Vec<crate::link::LinkSpan> {
        crate::link::links_on_viewport(&self.term.lock(), vrow)
    }

    /// Everything a hint label can stand for, over the whole viewport, as
    /// (viewport row, pick).
    pub fn viewport_picks(&self) -> Vec<(usize, crate::link::Pick)> {
        let t = self.term.lock();
        (0..t.screen_lines())
            .flat_map(|row| {
                crate::link::picks_on_viewport(&t, row as i32)
                    .into_iter()
                    .map(move |pick| (row, pick))
            })
            .collect()
    }

    /// The peek row's hit-test photograph. The presentation gates run
    /// inside the lock, on the same facts the painter would use.
    pub fn peek_row_snapshot(
        &self,
        row: i32,
        mode: crate::bidi_ctl::BidiReorder,
        facts: &ClaudeFacts,
    ) -> PeekSnapshot {
        let t = self.term.lock();
        let off = t.grid().display_offset() as u64;
        let term_alt = t.mode().contains(TermMode::ALT_SCREEN);
        let alt = mode.effective_alt(term_alt, facts.tracked_alt);
        let history = t.grid().history_size() as u64;
        let cells =
            crate::render::snapshot_grid_line(&t, crate::scroll::grid_line(row, off as i32));
        PeekSnapshot {
            cols: t.columns().max(1),
            alt,
            history,
            offset: off,
            cells,
        }
    }

    /// One visible row's hit-test photograph: cells, painter direction, and
    /// the reorder/alt gates — the same plan draw_pane uses, under one lock.
    pub fn visible_row_snapshot(
        &self,
        row: i32,
        mode: crate::bidi_ctl::BidiReorder,
        honor: bool,
        facts: &ClaudeFacts,
    ) -> RowSnapshot {
        let t = self.term.lock();
        let cols = t.columns().max(1);
        let rows = t.screen_lines().max(1);
        let row = row.min(rows as i32 - 1);
        let term_alt = t.mode().contains(TermMode::ALT_SCREEN);
        let alt = mode.effective_alt(term_alt, facts.tracked_alt);
        let (reorder, use_stamps) = facts.bidi.presentation(mode, honor, facts.running, alt);
        let history = t.grid().history_size() as u64;
        let off = t.grid().display_offset() as u64;
        let (dir, bidi_row) = crate::render::viewport_row_layout(&t, row as usize, |li| {
            if use_stamps {
                facts.bidi.direction_at(crate::bidi_ctl::viewport_line_abs(
                    facts.evicted,
                    history,
                    off,
                    li as u64,
                ))
            } else {
                crate::bidi_ctl::ParagraphDir::Default
            }
        });
        let cells = crate::render::snapshot_row(&t, row as usize);
        RowSnapshot {
            cols,
            row,
            alt,
            reorder,
            history,
            offset: off,
            cells,
            dir,
            bidi_row,
        }
    }

    /// Find a hit without moving this pane's viewport. Global search uses
    /// the returned line as its preview; choosing the row later performs the
    /// real `search_step` on the destination pane.
    pub fn search_peek(
        &self,
        query: &str,
        regex: bool,
    ) -> Option<(alacritty_terminal::term::search::Match, String)> {
        let mut t = self.term.lock();
        let m = if regex {
            crate::find_match_mode(
                &mut t,
                query,
                &None,
                alacritty_terminal::index::Direction::Left,
                true,
            )
        } else {
            crate::find_match(
                &mut t,
                query,
                &None,
                alacritty_terminal::index::Direction::Left,
            )
        };
        self.history_read(&mut t);
        let m = m?;
        let preview = text_of_grid_line(&t, m.start().line);
        Some((m, preview))
    }

    /// Live highlight while the search bar is typed: the nearest hit at or
    /// above the CURRENT view, without moving it, plus the count — one lock,
    /// so the bar's count matches the highlight the frame will draw.
    pub fn search_live(
        &self,
        query: &str,
        regex: bool,
    ) -> (
        Option<alacritty_terminal::term::search::Match>,
        Option<crate::SearchCount>,
    ) {
        let mut t = self.term.lock();
        let cols = t.columns();
        let bottom = t.screen_lines() as i32 - 1 - t.grid().display_offset() as i32;
        let from = alacritty_terminal::index::Point::new(
            alacritty_terminal::index::Line(bottom),
            alacritty_terminal::index::Column(cols.saturating_sub(1)),
        );
        let m = crate::find_match_from(
            &mut t,
            query,
            &None,
            alacritty_terminal::index::Direction::Left,
            regex,
            Some(from),
        );
        let count = crate::count_matches(&t, query, &m, regex);
        self.history_read(&mut t);
        (m, count)
    }

    /// The hits in view, and on the line above it that smooth scrolling shows.
    pub fn search_in_view(
        &self,
        query: &str,
        regex: bool,
    ) -> Vec<alacritty_terminal::term::search::Match> {
        let mut t = self.term.lock();
        let off = t.grid().display_offset() as i32;
        let lines = (-off - 1, t.screen_lines() as i32 - 1 - off);
        let found = crate::matches_between(&t, query, regex, lines);
        self.history_read(&mut t);
        found
    }

    /// Find the next/previous search hit, center it, and count hits against
    /// it — one lock for the whole step, so the bar's count matches the hit
    /// just found. The search core lives GUI-free at the crate root.
    pub fn search_step(
        &self,
        query: &str,
        hl: &Option<alacritty_terminal::term::search::Match>,
        dir: alacritty_terminal::index::Direction,
        regex: bool,
    ) -> (
        Option<alacritty_terminal::term::search::Match>,
        Option<crate::SearchCount>,
    ) {
        let mut t = self.term.lock();
        let m = if regex {
            crate::find_match_mode(&mut t, query, hl, dir, true)
        } else {
            crate::find_match(&mut t, query, hl, dir)
        };
        if let Some(m) = &m {
            // bring the hit into view, roughly centered
            let cur = t.grid().display_offset() as i32;
            let want = (-(m.start().line.0) + t.screen_lines() as i32 / 2)
                .clamp(0, t.grid().history_size() as i32);
            t.scroll_display(Scroll::Delta(want - cur));
        }
        // count against the hit just found, so the bar reads 2/17
        let count = crate::count_matches(&t, query, &m, regex);
        self.history_read(&mut t);
        (m, count)
    }

    /// Enter copy mode: drop the selection, toggle vi.
    pub fn enter_copy_mode(&self) {
        let mut t = self.term.lock();
        t.selection = None;
        t.toggle_vi_mode();
    }

    /// Leave copy mode: vi off (when on), selection gone, view at the
    /// prompt, where typing would have taken it anyway.
    pub fn exit_copy_mode(&self) {
        let mut t = self.term.lock();
        if t.mode().contains(TermMode::VI) {
            t.toggle_vi_mode();
        }
        t.selection = None;
        t.scroll_display(Scroll::Bottom);
    }

    /// Apply a copy-mode command. Horizontal motions map through the
    /// renderer's shaped layout when it is current; the lock stays here.
    pub fn copy_mode_apply(
        &self,
        cmd: crate::copymode::Cmd,
        layout: Option<(&crate::render::Renderer, crate::render::Rect)>,
    ) {
        use alacritty_terminal::vi_mode::ViMotion;
        let mut t = self.term.lock();
        match cmd {
            crate::copymode::Cmd::Motion(motion @ (ViMotion::Left | ViMotion::Right)) => {
                crate::copymode::move_horizontal(&mut t, layout, motion);
            }
            _ => crate::copymode::apply(&mut t, cmd),
        }
        self.history_read(&mut t);
    }

    /// Sub-line scrollback: pixel deltas move now, a wheel notch queues.
    /// The read–compute–apply stays atomic under one lock; the fractional
    /// state is the caller's, passed in and updated in place.
    pub fn smooth_scroll(
        &self,
        st: &mut crate::scroll::PaneScroll,
        lines: f32,
        pixel: bool,
    ) -> i32 {
        let mut t = self.term.lock();
        let offset = t.grid().display_offset() as i32;
        let history = t.grid().history_size() as i32;
        st.note_motion(Instant::now());
        let next = if pixel {
            st.apply_pixels(offset, history, lines)
        } else {
            st.queue_lines(lines);
            offset
        };
        let delta = next - offset;
        if delta != 0 {
            // Term::scroll_display, not the grid's: in copy mode this
            // keeps the vi cursor inside the viewport.
            t.scroll_display(crate::scroll::display_delta(offset, next));
            self.history_read(&mut t);
        }
        delta
    }

    /// Spend a pending notch and round onto a whole line before navigation.
    pub fn snap_smooth(&self, st: &mut crate::scroll::PaneScroll) -> i32 {
        let mut t = self.term.lock();
        let offset = t.grid().display_offset() as i32;
        let history = t.grid().history_size() as i32;
        let (next, _) = st.commit_for_navigation(offset, history);
        let delta = next - offset;
        if delta != 0 {
            t.scroll_display(crate::scroll::display_delta(offset, next));
            self.history_read(&mut t);
        }
        delta
    }

    /// Ease wheel notches. `None` on the alt screen: the caller drops the
    /// fraction, the integer path owns that screen.
    pub fn tick_smooth(&self, st: &mut crate::scroll::PaneScroll, dt_ms: f32) -> Option<i32> {
        let mut t = self.term.lock();
        if t.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let offset = t.grid().display_offset() as i32;
        let history = t.grid().history_size() as i32;
        let next = st.tick(offset, history, dt_ms);
        let delta = next - t.grid().display_offset() as i32;
        if delta != 0 {
            t.scroll_display(crate::scroll::display_delta(offset, next));
            self.history_read(&mut t);
        }
        Some(delta)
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

/// [`Session::new_output`]. The full-screen programs' own grid has no history
/// and shares no row with the primary one, so nothing is read from it.
pub(crate) fn new_output<T: alacritty_terminal::event::EventListener>(
    t: &Term<T>,
    meta: &mut SessionMeta,
) -> String {
    if t.mode().contains(TermMode::ALT_SCREEN) {
        return String::new();
    }
    let cursor = t.grid().cursor.point.line.0;
    let top = (meta.evicted + t.grid().history_size() as u64) as i64;
    let from = (meta.read_to as i64 - top).max(i32::MIN as i64) as i32;
    meta.read_to = (top + cursor as i64).max(0) as u64;
    whole_lines(t, from, cursor)
}

/// Grid rows `from..end` as text, one per line.
fn whole_lines<T: alacritty_terminal::event::EventListener>(
    t: &Term<T>,
    from: i32,
    end: i32,
) -> String {
    let last = Column(t.columns().saturating_sub(1));
    let mut text = String::new();
    for line in from.max(-(t.grid().history_size() as i32))..end {
        let line = alacritty_terminal::index::Line(line);
        text.push_str(&crate::copyclean::cells_to_string(t, line, Column(0), last));
        text.push('\n');
    }
    text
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
mod tests {
    use super::*;
    use crate::shellint::{
        expand_env, is_powershell, nonce_capture_ps, powershell_setup, shell_family,
        shell_integration_ps, ShellFamily, NONCE_PS_EXPR,
    };

    #[test]
    fn spawn_directory_falls_back_without_faking_a_shell_report() {
        let start = std::env::temp_dir()
            .to_string_lossy()
            .trim_end_matches('\\')
            .to_string();
        let reported = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let mut meta = SessionMeta {
            initial_cwd: Some(start.clone()),
            ..SessionMeta::default()
        };
        assert!(meta.reported_cwd().is_none());
        assert_eq!(meta.spawn_cwd(), Some(start.clone()));
        meta.cwd = Some(reported.clone());
        assert_eq!(meta.spawn_cwd(), Some(reported));
        meta.cwd = Some(r"\\server\share".into());
        assert_eq!(meta.spawn_cwd(), Some(start));
        meta.initial_cwd = Some(r"\\server\share".into());
        assert!(meta.spawn_cwd().is_none());
    }

    #[cfg(windows)]
    #[test]
    fn elevated_environment_removes_startup_code_even_with_nonunicode_values() {
        use std::os::windows::ffi::OsStringExt;
        let mut cmd = CommandBuilder::new("bash.exe");
        cmd.env_clear();
        for name in [
            "PROMPT_COMMAND",
            "BASH_ENV",
            "ENV",
            "PS0",
            "PS1",
            "PS4",
            "SHELLOPTS",
            "BASHOPTS",
            "CDPATH",
            "GLOBIGNORE",
            "CYGWIN",
            "LD_PRELOAD",
            "__BAYAN_SI",
        ] {
            cmd.env(name, "untrusted");
        }
        cmd.env(
            "BASH_FUNC_dirname%%",
            std::ffi::OsString::from_wide(&[0xd800]),
        );
        cmd.env("BAYAN_PROMPT_NONCE", "inherited");
        cmd.env("SYSTEMROOT", r"C:\Windows");
        sanitize_elevated_environment(&mut cmd, true);
        for name in [
            "PROMPT_COMMAND",
            "BASH_ENV",
            "ENV",
            "PS0",
            "PS1",
            "PS4",
            "SHELLOPTS",
            "BASHOPTS",
            "CDPATH",
            "GLOBIGNORE",
            "CYGWIN",
            "LD_PRELOAD",
            "__BAYAN_SI",
            "BASH_FUNC_dirname%%",
            "BAYAN_PROMPT_NONCE",
        ] {
            assert!(cmd.get_env(name).is_none(), "{name} survived");
        }
        assert_eq!(
            cmd.get_env("SYSTEMROOT"),
            Some(std::ffi::OsStr::new(r"C:\Windows"))
        );
        assert_eq!(
            cmd.get_env("INPUTRC"),
            Some(std::ffi::OsStr::new("/dev/null"))
        );
        assert_eq!(
            cmd.get_env("HISTFILE"),
            Some(std::ffi::OsStr::new("/dev/null"))
        );
    }

    #[test]
    fn normal_environment_keeps_user_prompt_and_functions_unchanged() {
        let mut cmd = CommandBuilder::new("bash.exe");
        cmd.env_clear();
        cmd.env("PROMPT_COMMAND", "user prompt");
        cmd.env("BASH_FUNC_fixture%%", "() { :; }");
        let before = cmd.clone();
        sanitize_elevated_environment(&mut cmd, false);
        assert_eq!(cmd, before);
    }

    #[test]
    fn elevated_explicit_bash_keeps_command_bytes_but_suppresses_startup() {
        let args = vec![
            "-c".into(),
            "printf '%s' \"$1\"".into(),
            "--".into(),
            "عربي & literal".into(),
        ];
        let mut cmd = CommandBuilder::new("bash.exe");
        cmd.env_clear();
        cmd.env("BASH_ENV", "untrusted-file");
        // prepare adds the protected-startup flags before the command bytes;
        // raw argv keeps the command's own arguments verbatim.
        let argv: Vec<String> = std::iter::once("bash.exe".to_string())
            .chain(args.iter().cloned())
            .collect();
        let prepared = crate::shellint::prepare(
            "bash.exe",
            Some(&argv),
            crate::shellint::Policy {
                enabled: false,
                elevated: true,
                nonce: NONCE_OFF.into(),
            },
            &Default::default(),
        )
        .unwrap();
        let expected: Vec<String> = ["--noprofile", "--norc", "-p"]
            .into_iter()
            .map(String::from)
            .chain(args)
            .collect();
        assert_eq!(prepared.args, expected);
        // the inherited environment is filtered separately, before the
        // generated integration env is applied
        sanitize_elevated_environment(&mut cmd, true);
        assert!(cmd.get_env("BASH_ENV").is_none());
    }

    #[test]
    fn an_elevated_powershell_setup_does_not_inject_oh_my_posh() {
        let theme = r"C:\Users\me\.poshthemes\evil.omp.json";
        let elevated = powershell_setup(true, true, Some(theme), true);
        assert!(
            !elevated.to_ascii_lowercase().contains("oh-my-posh"),
            "{elevated}"
        );
        assert!(!elevated.contains("Invoke-Expression"), "{elevated}");
        assert!(!elevated.contains("$PROFILE"), "{elevated}");
        assert!(
            elevated.contains("UTF8Encoding"),
            "UTF-8 still has to be set"
        );
        let ordinary = powershell_setup(false, true, Some(theme), true);
        assert!(ordinary.contains("oh-my-posh"));
        assert!(ordinary.contains("Invoke-Expression"));
        assert!(ordinary.contains("evil.omp.json"));
    }

    #[test]
    fn a_panic_holding_the_term_lock_does_not_poison_it() {
        // Session::term is a FairMutex for this: a std Mutex would hand
        // every later lock a PoisonError, and the window would die with
        // the reader thread.
        let term = Arc::new(FairMutex::new(0u32));
        let held = Arc::clone(&term);
        let died = std::thread::spawn(move || {
            let mut t = held.lock();
            *t = 7;
            panic!("reader thread dies holding the lock");
        })
        .join();
        assert!(died.is_err());
        assert_eq!(*term.lock(), 7);
    }

    #[test]
    fn paste_normalizes_newlines_and_blocks_injection() {
        assert_eq!(normalize_paste("a\r\nb\nc", false), "a\rb\rc");
        // bracketed: wrapped. The ESC is gone; the leftover "[201~" cannot
        // close the bracket the way the whole end-marker used to.
        assert_eq!(
            normalize_paste("safe\x1b[201~evil\n", true),
            "\x1b[200~safe[201~evil\r\x1b[201~"
        );
    }

    /// A single `.replace("\x1b[201~")` turns `\x1b[20\x1b[201~1~` back into
    /// `\x1b[201~`. Every ESC has to go, and the card has to show the bytes.
    #[test]
    fn paste_strips_nested_bracket_end() {
        let out = normalize_paste("\x1b[20\x1b[201~1~", true);
        let body = out
            .strip_prefix("\x1b[200~")
            .and_then(|s| s.strip_suffix("\x1b[201~"))
            .expect("wrapped");
        assert_eq!(body, "[20[201~1~");
        assert!(!body.chars().any(|c| c == '\u{1b}'));
        // other C0 (BEL) and C1 (U+009B, the 8-bit CSI) do not survive; a tab does
        assert_eq!(normalize_paste("a\u{7}b\u{9b}c\t", false), "abc\t");
        assert_eq!(paste_preview("echo\r\x1b[2J", 48), "echo␍␛[2J");
        assert_eq!(
            needs_paste_guard("echo\r\x1b[2J").map(|g| g.risk),
            Some(PasteRisk::EnterAndControl)
        );
    }

    #[test]
    fn a_bracketed_paste_does_not_count_as_submitting_a_command() {
        assert!(submits_a_command(b"ls\r"));
        assert!(submits_a_command(b"\r"));
        assert!(!submits_a_command(b"abc"));
        // the wrapped payload of normalize_paste(_, true) carries \r inside
        let wrapped = normalize_paste("a\nb\n", true);
        assert!(wrapped.contains('\r'));
        assert!(!submits_a_command(wrapped.as_bytes()));
        // an UNbracketed multi-line paste really does run lines: still a submit
        assert!(submits_a_command(
            normalize_paste("a\nb\n", false).as_bytes()
        ));
    }

    #[test]
    fn paste_guard_triggers_on_danger_only() {
        assert_eq!(needs_paste_guard("ls -la"), None);
        assert_eq!(
            needs_paste_guard("line1\nline2").map(|g| (g.lines, g.chars)),
            Some((2, 11))
        );
        // a single trailing newline still counts as multi-line intent
        assert_eq!(needs_paste_guard("rm -rf x\n").map(|g| g.lines), Some(1));
        let huge = "x".repeat(3000);
        assert_eq!(needs_paste_guard(&huge).map(|g| g.lines), Some(1));
        assert_eq!(
            needs_paste_guard(&huge).map(|g| g.risk),
            Some(PasteRisk::TooLong)
        );
    }

    /// BAYAN-002: CR is Enter. A short CR-separated paste must ask, and so
    /// must other controls. The size cap is in characters, not UTF-8 bytes.
    #[test]
    fn paste_guard_treats_cr_and_controls_as_dangerous() {
        assert_eq!(
            needs_paste_guard("echo hi\recho pwned\r").map(|g| (g.lines, g.chars)),
            Some((2, 19))
        );
        assert_eq!(
            needs_paste_guard("whoami\r").map(|g| (g.lines, g.chars)),
            Some((1, 7))
        );
        // under the old 2000-byte cap, and still a submit
        assert!(needs_paste_guard(&"whoami\r".repeat(200)).is_some());
        // CRLF is one break, not two
        assert_eq!(
            needs_paste_guard("a\r\nb").map(|g| (g.lines, g.chars)),
            Some((2, 4))
        );
        assert_eq!(
            needs_paste_guard("a\u{2028}b").map(|g| (g.lines, g.chars)),
            Some((2, 3))
        );
        assert_eq!(
            needs_paste_guard("a\u{2029}b").map(|g| (g.lines, g.chars)),
            Some((2, 3))
        );
        assert_eq!(
            needs_paste_guard("a\u{0085}b").map(|g| (g.lines, g.chars)),
            Some((2, 3))
        );
        assert!(needs_paste_guard("echo \u{1b}[2J").is_some());
        assert!(needs_paste_guard("del\u{7f}").is_some());
        // a tab is indentation, not a command
        assert_eq!(needs_paste_guard("col1\tcol2"), None);
        let arabic = "م".repeat(1500);
        assert_eq!(arabic.len(), 3000, "two bytes per letter");
        assert_eq!(needs_paste_guard(&arabic), None);
        assert_eq!(needs_paste_guard(&"x".repeat(2000)), None);
        assert!(needs_paste_guard(&"x".repeat(2001)).is_some());
    }

    /// The `TooLong` ceiling is configurable; breaks and controls confirm at
    /// any length, and the default wrapper keeps the historical 2000.
    #[test]
    fn paste_guard_honors_a_configurable_length_limit() {
        assert_eq!(DEFAULT_PASTE_WARN_CHARS, 2000);
        // a lower limit confirms a shorter paste
        assert!(needs_paste_guard_with_limit(&"x".repeat(501), 500).is_some());
        assert_eq!(needs_paste_guard_with_limit(&"x".repeat(500), 500), None);
        assert_eq!(
            needs_paste_guard_with_limit(&"x".repeat(501), 500).map(|g| g.risk),
            Some(PasteRisk::TooLong)
        );
        // a higher limit lets a longer paste through
        assert_eq!(
            needs_paste_guard_with_limit(&"x".repeat(5000), 10_000),
            None
        );
        assert!(needs_paste_guard_with_limit(&"x".repeat(10_001), 10_000).is_some());
        // line breaks and controls still confirm well under the limit
        assert!(needs_paste_guard_with_limit("a\nb", 1_000_000).is_some());
        assert!(needs_paste_guard_with_limit("a\u{1b}b", 1_000_000).is_some());
        // the default wrapper is the historical limit
        assert_eq!(
            needs_paste_guard(&"x".repeat(2001)),
            needs_paste_guard_with_limit(&"x".repeat(2001), DEFAULT_PASTE_WARN_CHARS)
        );
    }

    /// Overrides and zero-width characters are not `is_control`. A confirmed
    /// paste must not send them. LRM, RLM, and ALM are not in this set.
    /// ZWJ and ZWNJ stay: shaping needs them.
    #[test]
    fn a_word_ends_at_the_punctuation_of_its_own_script() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::index::{Line, Point, Side};
        use alacritty_terminal::selection::{Selection, SelectionType};
        let size = TermSize { cols: 40, rows: 2 };
        for (line, col, word) in [
            ("你好，世界！", 0, "你好"),
            ("你好，世界！", 6, "世界"),
            ("هل وصلت؟ نعم، وصلت", 4, "وصلت"),
            ("שלום, עולם", 7, "עולם"),
            ("скажи «привет» мне", 8, "привет"),
            ("don’t stop", 1, "don’t"),
        ] {
            let mut t = Term::new(
                Config {
                    semantic_escape_chars: word_breaks(),
                    ..Config::default()
                },
                &size,
                VoidListener,
            );
            alacritty_terminal::vte::ansi::Processor::<
                alacritty_terminal::vte::ansi::StdSyncHandler,
            >::new()
            .advance(&mut t, line.as_bytes());
            let at = Point::new(Line(0), Column(col));
            t.selection = Some(Selection::new(SelectionType::Semantic, at, Side::Left));
            assert_eq!(t.selection_to_string().as_deref(), Some(word), "{line}");
        }
    }

    #[test]
    fn paste_guard_flags_bidi_overrides_and_zero_width() {
        for (c, label) in [
            ('\u{200B}', "<ZWSP>"),
            ('\u{202A}', "<LRE>"),
            ('\u{202B}', "<RLE>"),
            ('\u{202C}', "<PDF>"),
            ('\u{202D}', "<LRO>"),
            ('\u{202E}', "<RLO>"),
            ('\u{2060}', "<WJ>"),
            ('\u{2066}', "<LRI>"),
            ('\u{2067}', "<RLI>"),
            ('\u{2068}', "<FSI>"),
            ('\u{2069}', "<PDI>"),
            ('\u{FEFF}', "<BOM>"),
        ] {
            let text = format!("ab{c}cd");
            assert_eq!(
                needs_paste_guard(&text).map(|g| g.risk),
                Some(PasteRisk::Control),
                "{label} must confirm"
            );
            assert_eq!(normalize_paste(&text, false), "abcd");
            assert_eq!(paste_preview(&text, 48), format!("ab{label}cd"));
        }
        assert_eq!(
            needs_paste_guard("a\u{200D}b\u{200C}c"),
            None,
            "ZWJ and ZWNJ stay"
        );
        assert_eq!(
            normalize_paste("a\u{200D}b\u{200C}c", false),
            "a\u{200D}b\u{200C}c"
        );
    }

    /// Arabic copied from the web is full of LRM, RLM, and ALM. Those marks
    /// paste straight through. An override still stops for the card.
    #[test]
    fn arabic_with_lrm_and_rlm_pastes_without_a_card() {
        let text = "السلام\u{200E} عليكم\u{200F} و\u{061C}رحمة";
        assert_eq!(needs_paste_guard(text), None);
        assert_eq!(normalize_paste(text, false), text);
        for (c, label) in [
            ('\u{200E}', "<LRM>"),
            ('\u{200F}', "<RLM>"),
            ('\u{061C}', "<ALM>"),
        ] {
            let marked = format!("مرحبا{c}بك");
            assert_eq!(needs_paste_guard(&marked), None, "{label}");
            assert_eq!(normalize_paste(&marked, false), marked);
            // the card still draws the mark as text, so a mixed paste cannot
            // be reordered by a mark that did not itself open the card
            assert_eq!(paste_preview(&marked, 48), format!("مرحبا{label}بك"));
        }
        assert_eq!(
            needs_paste_guard("السلام\u{202E}عليكم").map(|g| g.risk),
            Some(PasteRisk::Control)
        );
        assert_eq!(normalize_paste("السلام\u{202E}عليكم", false), "السلامعليكم");
    }

    #[test]
    fn dropped_paths_are_shell_ready() {
        use std::path::Path;
        // PowerShell literals, including a path with no spaces: an unquoted
        // `$` is not "safe enough".
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\tools\app.exe"), "powershell.exe").as_deref(),
            Some(r"'C:\tools\app.exe' ")
        );
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\My Files\doc.txt"), "powershell.exe").as_deref(),
            Some(r"'C:\My Files\doc.txt' ")
        );
    }

    /// BAYAN-004: `$(…)`, `&`, and backticks must be literals, per shell.
    #[test]
    fn dropped_paths_are_quoted_for_the_running_shell() {
        use std::path::Path;
        // PowerShell expands `$(…)` and backticks inside double quotes, and
        // an unquoted path is worse. Single quotes, apostrophe doubled.
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\tmp\$(calc).txt"), "powershell.exe").as_deref(),
            Some(r"'C:\tmp\$(calc).txt' ")
        );
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\My Files\$(calc).txt"), "pwsh.exe -NoLogo").as_deref(),
            Some(r"'C:\My Files\$(calc).txt' ")
        );
        assert_eq!(
            dropped_path_arg(
                Path::new(r"C:\tmp\a`ncalc.txt"),
                "powershell.exe -NoProfile"
            )
            .as_deref(),
            Some(r"'C:\tmp\a`ncalc.txt' ")
        );
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\o'$(calc).txt"), "powershell.exe").as_deref(),
            Some(r"'C:\o''$(calc).txt' ")
        );
        // cmd: `&` is a separator until the path is quoted. `%` and `!` still
        // expand inside those quotes, so the drop is refused.
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\tmp\a&calc.exe"), "cmd.exe").as_deref(),
            Some("\"C:\\tmp\\a&calc.exe\" ")
        );
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\tools\app.exe"), "cmd.exe").as_deref(),
            Some(r#""C:\tools\app.exe" "#)
        );
        // `C:\` quoted naively is `"C:\"` — the backslash eats the quote.
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\"), "cmd.exe").as_deref(),
            Some(r#""C:\." "#)
        );
        assert_eq!(
            dropped_path_arg(
                Path::new(r"C:\tmp\a&calc.exe"),
                r"C:\Windows\System32\cmd.exe"
            )
            .as_deref(),
            Some(r#""C:\tmp\a&calc.exe" "#)
        );
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\tmp\%COMSPEC%.txt"), "cmd.exe"),
            None
        );
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\tmp\!PATH!.txt"), "cmd.exe"),
            None
        );
        // Git Bash and WSL are POSIX shells. `'\''` is the embedded apostrophe.
        let bash = r"C:\Program Files\Git\usr\bin\bash.exe --login -i";
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\tmp\$(calc).txt"), bash).as_deref(),
            Some(r"'C:\tmp\$(calc).txt' ")
        );
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\o'brien.txt"), "wsl.exe -d Ubuntu").as_deref(),
            Some("'C:\\o'\\''brien.txt' ")
        );
        // an unknown program follows PowerShell quoting, not "no quotes"
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\tmp\$(calc).txt"), "elvish.exe").as_deref(),
            Some(r"'C:\tmp\$(calc).txt' ")
        );
        // CR/LF in a name would be Enter. Refuse for every shell.
        assert_eq!(
            dropped_path_arg(Path::new("C:\\tmp\\a\nb.txt"), "powershell.exe"),
            None
        );
        assert_eq!(
            dropped_path_arg(Path::new("C:\\tmp\\a\rb.txt"), "cmd.exe"),
            None
        );
        assert_eq!(
            dropped_path_arg(Path::new("C:\\tmp\\a\rb.txt"), "wsl.exe -d Ubuntu"),
            None
        );
    }

    /// PowerShell treats U+2018..=U+201B as `'`. Doubling them is the same
    /// rule as the ASCII quote, including the unknown-shell fallback and the
    /// oh-my-posh theme argument (both call `powershell_escape_single`).
    #[test]
    fn powershell_doubles_smart_single_quotes() {
        use std::path::Path;
        let name = "C:\\tmp\\a\u{2019};calc;\u{2019}.txt";
        let doubled = "'C:\\tmp\\a\u{2019}\u{2019};calc;\u{2019}\u{2019}.txt' ";
        assert_eq!(
            dropped_path_arg(Path::new(name), "powershell.exe").as_deref(),
            Some(doubled)
        );
        let mixed = format!(
            "C:\\tmp\\{}a{}b{}c{}.txt",
            '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'
        );
        for shell in ["powershell.exe", "pwsh.exe", "elvish.exe"] {
            let q = dropped_path_arg(Path::new(&mixed), shell).unwrap();
            for cp in ['\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'] {
                assert_eq!(
                    q.chars().filter(|c| *c == cp).count(),
                    2,
                    "{shell} left {cp:?} single in {q}"
                );
            }
        }
        // the theme path interpolates this into `--config '…'`
        assert_eq!(
            powershell_escape_single("D:\\themes\\o'night\u{2019}.omp.json"),
            "D:\\themes\\o''night\u{2019}\u{2019}.omp.json"
        );
    }

    /// `git-bash.exe` is bash. fish rejects `'\\''`. A full path to cmd.exe
    /// is cmd, same as the bare name `shell_family` uses for the spawn branch.
    #[test]
    fn shell_family_quotes_git_bash_fish_and_cmd() {
        use std::path::Path;
        assert_eq!(
            shell_family(r"C:\Program Files\Git\git-bash.exe"),
            ShellFamily::Posix
        );
        assert_eq!(shell_family("notbash.exe"), ShellFamily::PowerShell);
        assert_eq!(
            shell_family(r"C:\Windows\System32\cmd.exe"),
            ShellFamily::Cmd
        );
        assert_eq!(shell_family("cmd.exe /K chcp 65001"), ShellFamily::Cmd);
        assert_eq!(shell_family("fish.exe"), ShellFamily::Fish);
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\o'brien.txt"), "git-bash.exe").as_deref(),
            Some("'C:\\o'\\''brien.txt' ")
        );
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\o'brien.txt"), "fish.exe").as_deref(),
            Some(r"'C:\\o\'brien.txt' ")
        );
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\"), "fish.exe").as_deref(),
            Some(r"'C:\\' ")
        );
    }

    /// Fish collapses `\\` inside single quotes. Escaping the apostrophe
    /// first makes `C:\d\';calc;#.txt` close the quote and run `calc`.
    #[test]
    fn fish_doubles_backslash_before_escaping_quote() {
        use std::path::Path;
        let attack = "C:\\d\\';calc;#.txt";
        let quoted = dropped_path_arg(Path::new(attack), "fish.exe").unwrap();
        assert_eq!(quoted, r"'C:\\d\\\';calc;#.txt' ");
        assert_eq!(fish_single_quote_value(&quoted), attack);
        // neighbours: apostrophe with no slash in front of it, a plain path,
        // and a drive root (the old `C:\.` rewrite is gone)
        for path in [r"C:\o'brien.txt", r"C:\tmp\file.txt", r"C:\"] {
            let q = dropped_path_arg(Path::new(path), "fish.exe").unwrap();
            assert_eq!(fish_single_quote_value(&q), path, "{q}");
        }
    }

    /// What fish single quotes mean: `\\` is one backslash, `\'` is one quote,
    /// and a bare `'` would have closed the literal.
    fn fish_single_quote_value(typed: &str) -> String {
        let s = typed.trim();
        assert!(s.starts_with('\'') && s.ends_with('\''), "{typed}");
        let body = &s[1..s.len() - 1];
        let mut out = String::new();
        let mut it = body.chars();
        while let Some(c) = it.next() {
            if c == '\\' {
                out.push(it.next().expect("dangling fish escape"));
            } else {
                assert_ne!(c, '\'', "quote closed early in {typed}");
                out.push(c);
            }
        }
        out
    }

    /// nushell raw strings, with enough `#` that a `'#` in the name cannot close it.
    #[test]
    fn nu_quotes_with_a_raw_string() {
        use std::path::Path;
        assert_eq!(shell_family("nu.exe"), ShellFamily::Nu);
        assert_eq!(shell_family(r"C:\Program Files\nu\nu.exe"), ShellFamily::Nu);
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\tmp\$(calc).txt"), "nu.exe").as_deref(),
            Some(r"r#'C:\tmp\$(calc).txt'# ")
        );
        let smart = "C:\\tmp\\a\u{2019};calc;\u{2019}.txt";
        assert_eq!(
            dropped_path_arg(Path::new(smart), "nu.exe").as_deref(),
            Some("r#'C:\\tmp\\a\u{2019};calc;\u{2019}.txt'# ")
        );
        // one hash would end the literal at `'#`
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\a'#calc.txt"), "nu.exe").as_deref(),
            Some(r"r##'C:\a'#calc.txt'## ")
        );
        assert_eq!(
            dropped_path_arg(Path::new(r"C:\o'brien.txt"), "nu.exe").as_deref(),
            Some(r"r#'C:\o'brien.txt'# ")
        );
    }

    /// Alt-screen and a shell that is not at its prompt must confirm. A drop
    /// into a program that asked for bracketed paste is wrapped after quoting.
    #[test]
    fn drop_off_prompt_confirms_and_bracketed_wraps() {
        use std::path::Path;
        assert!(
            drop_needs_confirm(true, true, "safe", DEFAULT_PASTE_WARN_CHARS),
            "alt screen, even at a prompt mark"
        );
        assert!(
            drop_needs_confirm(false, false, "safe", DEFAULT_PASTE_WARN_CHARS),
            "no OSC 133 B"
        );
        assert!(
            !drop_needs_confirm(false, true, r"'C:\safe.txt' ", DEFAULT_PASTE_WARN_CHARS),
            "cooked prompt types immediately"
        );
        // RLO / ZWSP in the name would be stripped on the way to the shell
        // with no card. A prompt does not make that silent.
        let rlo = dropped_path_arg(Path::new("C:\\d\\a\u{202E}b.txt"), "powershell.exe").unwrap();
        assert!(
            drop_needs_confirm(false, true, &rlo, DEFAULT_PASTE_WARN_CHARS),
            "RLO at the prompt still confirms"
        );
        let zwsp = dropped_path_arg(Path::new("C:\\d\\a\u{200B}b.txt"), "cmd.exe").unwrap();
        assert!(drop_needs_confirm(
            false,
            true,
            &zwsp,
            DEFAULT_PASTE_WARN_CHARS
        ));
        let zwj = dropped_path_arg(Path::new("C:\\d\\a\u{200D}b.txt"), "powershell.exe").unwrap();
        assert!(
            !drop_needs_confirm(false, true, &zwj, DEFAULT_PASTE_WARN_CHARS),
            "ZWJ is part of the name"
        );
        // LRM / RLM / ALM do not confirm a paste. In a filename they still do.
        for mark in ['\u{200E}', '\u{200F}', '\u{061C}'] {
            let raw = format!("C:\\d\\a{mark}b.txt");
            let quoted = dropped_path_arg(Path::new(&raw), "powershell.exe").unwrap();
            assert!(
                drop_needs_confirm(false, true, &quoted, DEFAULT_PASTE_WARN_CHARS),
                "{mark:?} in a dropped name still confirms"
            );
        }
        let arg = dropped_path_arg(Path::new(r"C:\tmp\a&calc.exe"), "powershell.exe").unwrap();
        let wrapped = normalize_paste(&arg, true);
        assert!(wrapped.starts_with("\x1b[200~"), "{wrapped:?}");
        assert!(wrapped.ends_with("\x1b[201~"), "{wrapped:?}");
        assert!(wrapped.contains(r"'C:\tmp\a&calc.exe'"), "{wrapped:?}");
        assert_eq!(normalize_paste(&arg, false), arg);
    }

    #[test]
    fn shell_choices_come_from_detection() {
        // The old contract was "the installed trio" and capped the list at 3.
        // Detection replaced it: Git Bash and every WSL distro now appear too,
        // so the cap is gone deliberately, not by accident.
        let c: Vec<String> = crate::shells::detect()
            .into_iter()
            .map(|s| s.command)
            .collect();
        assert_eq!(c[0], DEFAULT_SHELL, "PowerShell 5 leads (always present)");
        assert!(c.contains(&"cmd.exe".to_string()));
        let mut sorted = c.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            c.len(),
            "cycling must not repeat a shell: {c:?}"
        );
        // family detection drives the setup injection
        assert!(is_powershell("powershell.exe"));
        assert!(is_powershell(r"C:\Program Files\PowerShell\7\pwsh.exe"));
        assert!(!is_powershell("cmd.exe"));
        assert!(!is_powershell("nu.exe"));
        // the no-profile variant is still the PowerShell family: it must keep
        // UTF-8 setup and OSC 133 marks, or command lights die on that entry
        assert!(is_powershell("powershell.exe -NoProfile"));
    }

    #[test]
    fn a_portable_profile_path_still_resolves() {
        // the regression this guards: making $PROFILE portable replaced an
        // absolute path with "$env:USERPROFILE\\..." — and the existence
        // check on that literal string always fails, silently dropping the
        // prompt theme with no error anywhere
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        assert!(!home.is_empty(), "test needs USERPROFILE");
        for form in [
            "$env:USERPROFILE\\.poshthemes\\kali.omp.json",
            "%USERPROFILE%\\.poshthemes\\kali.omp.json",
            "~\\.poshthemes\\kali.omp.json",
        ] {
            let out = expand_env(form);
            assert!(out.starts_with(&home), "{form} did not expand: {out}");
            assert!(
                !out.contains("$env:") && !out.contains('%'),
                "leftover: {out}"
            );
        }
        // an already-absolute path passes through untouched
        let abs = format!("{home}\\.poshthemes\\pure.omp.json");
        assert_eq!(expand_env(&abs), abs);
    }

    #[test]
    fn the_launcher_directory_is_honoured_except_under_windows() {
        // a shortcut's "Start in" is the standard way to pick the open folder
        assert!(!is_under(r"C:\Users\Admin\Desktop", r"C:\Windows"));
        // ...but a process handed System32 must fall back, and Windows paths
        // are case-insensitive, so a plain starts_with would miss these
        assert!(is_under(r"C:\Windows\System32", r"C:\Windows"));
        assert!(is_under(r"c:\windows\system32", r"C:\Windows"));
        assert!(is_under(
            r"C:\WINDOWS\System32\WindowsPowerShell",
            r"c:\Windows"
        ));
        // the root itself counts as inside it
        assert!(is_under(r"C:\Windows", r"C:\Windows"));
        // a sibling that merely shares a prefix does NOT — the trap a naive
        // starts_with falls into
        assert!(!is_under(r"C:\WindowsApps\thing", r"C:\Windows"));
        // forward slashes normalise to the same answer
        assert!(is_under("C:/Windows/System32", r"C:\Windows"));
    }

    #[test]
    fn command_lines_split_into_program_and_args() {
        // guards: CommandBuilder::new(whole_line) would try to spawn a program
        // literally named "powershell.exe -NoProfile"
        assert_eq!(split_command("cmd.exe"), ("cmd.exe".into(), vec![]));
        assert_eq!(
            split_command("powershell.exe -NoProfile"),
            ("powershell.exe".into(), vec!["-NoProfile".to_string()])
        );
        assert_eq!(
            split_command(r"C:\PROGRA~1\Git\usr\bin\bash.exe --login -i"),
            (
                r"C:\PROGRA~1\Git\usr\bin\bash.exe".into(),
                vec!["--login".to_string(), "-i".to_string()]
            )
        );
        assert_eq!(
            split_command("wsl.exe -d Ubuntu"),
            (
                "wsl.exe".into(),
                vec!["-d".to_string(), "Ubuntu".to_string()]
            )
        );
        // a program path WITH spaces must survive: splitting on the first
        // space would yield "C:\Program" and break is_powershell
        assert_eq!(
            split_command(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            (r"C:\Program Files\PowerShell\7\pwsh.exe".into(), vec![])
        );
        // BAYAN-016: ".exe" inside a directory name is not the boundary
        let none = |_: &str| false;
        assert_eq!(
            split_command_with(r"C:\tools\app.exe.d\run.exe -x", none),
            (r"C:\tools\app.exe.d\run.exe".into(), vec!["-x".to_string()])
        );
        // an argument ending in .exe stays an argument for a bare program…
        assert_eq!(
            split_command_with(r"pwsh.exe -File C:\x\setup.exe", none),
            (
                "pwsh.exe".into(),
                vec!["-File".to_string(), r"C:\x\setup.exe".to_string()]
            )
        );
        // …and for a path program that exists
        let only = |p: &str| p == r"C:\Program Files\A B\run.exe";
        assert_eq!(
            split_command_with(r"C:\Program Files\A B\run.exe C:\y\z.exe", only),
            (
                r"C:\Program Files\A B\run.exe".into(),
                vec![r"C:\y\z.exe".to_string()]
            )
        );
        // a spaced path whose first ".exe word" does not exist: the later
        // existing one is the program
        let later = |p: &str| p == r"C:\My.exe Tools\real.exe";
        assert_eq!(
            split_command_with(r"C:\My.exe Tools\real.exe --go", later),
            (r"C:\My.exe Tools\real.exe".into(), vec!["--go".to_string()])
        );
        // every detected shell splits to a real program
        for c in crate::shells::detect().into_iter().map(|s| s.command) {
            let (prog, _) = split_command(&c);
            assert!(
                prog.to_lowercase().ends_with(".exe"),
                "bad program in {c:?}"
            );
        }
    }

    #[test]
    fn regex_escape_makes_literals() {
        assert_eq!(regex_escape("a.b*c"), r"a\.b\*c");
        assert_eq!(regex_escape("plain"), "plain");
        assert_eq!(regex_escape("x(1)[2]{3}"), r"x\(1\)\[2\]\{3\}");
    }

    #[test]
    fn select_all_covers_the_whole_retained_buffer() {
        use alacritty_terminal::index::Point;
        let (mut t, mut p, _, _) = test_term();
        p.advance(
            &mut t,
            b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven\r\neight",
        );
        assert!(t.grid().history_size() > 0, "the fixture must scroll");
        select_all_term(&mut t);
        let range = t.selection.as_ref().unwrap().to_range(&t).unwrap();
        assert_eq!(range.start, Point::new(t.topmost_line(), Column(0)));
        assert_eq!(range.end, Point::new(t.bottommost_line(), t.last_column()));
        let text = t.selection_to_string().unwrap();
        assert!(text.starts_with("one"), "history is included: {text:?}");
        assert!(
            text.contains("eight"),
            "the live screen is included: {text:?}"
        );
        assert!(!t.selection.as_ref().unwrap().is_empty());
    }

    /// A wheel scroll during a held drag must not lose the selection: the
    /// anchor stays fixed in history, and the endpoint re-maps through the
    /// NEW display offset when the drag extends in the scrolled viewport.
    #[test]
    fn wheel_scroll_keeps_the_selection_anchor_and_the_endpoint_follows() {
        use alacritty_terminal::index::{Line, Point, Side};
        use alacritty_terminal::selection::SelectionType;
        let (session, _) =
            Session::headless(TermSize { cols: 20, rows: 10 }, crate::test_proxy(), 0);
        // 30 lines into a 10-row grid: 20 lines of scrollback history.
        {
            let mut t = session.test_term();
            let mut processor: Processor = Processor::new();
            for i in 0..30 {
                processor.advance(&mut *t, format!("line {i}\r\n").as_bytes());
            }
        }
        assert_eq!(
            session.scroll_facts().offset,
            0,
            "the view starts at the bottom"
        );
        // Press at viewport row 5, column 3: anchor Line(5). A non-zero
        // column keeps the anchor's own line inside the range when the drag
        // reverses above it (a Left side at column 0 would exclude the cell).
        let anchor = session.start_selection(SelectionType::Simple, 5, 3, Side::Left);
        assert_eq!(anchor, Point::new(Line(5), Column(3)));
        // a few cells of drag so the selection is a real range, not a point
        session.extend_selection_drag(5, 6, Side::Left, None);
        // Wheel up three lines: the selection survives, the anchor unmoved.
        session.scroll_display_by(3);
        assert_eq!(session.scroll_facts().offset, 3);
        let sel = session
            .selection()
            .expect("the selection survives the scroll");
        {
            let t = session.test_term();
            let range = sel.to_range(&t).expect("a non-empty range");
            assert_eq!(range.start, anchor, "the anchor stays fixed in history");
        }
        // Drag-extend at viewport row 2 in the scrolled view: the endpoint
        // maps through the NEW offset to absolute Line(-1), a history line.
        session.extend_selection_drag(2, 0, Side::Left, None);
        let sel = session.selection().expect("the selection is still live");
        let t = session.test_term();
        let range = sel.to_range(&t).expect("a multi-line range");
        assert_eq!(range.start, Point::new(Line(-1), Column(0)));
        assert_eq!(range.end.line, Line(5));
        assert!(
            range.start.line < Line(0),
            "the endpoint reached into history: {range:?}"
        );
    }

    /// Scrolling back down during the same drag keeps working: the endpoint
    /// follows the viewport back toward the live screen.
    #[test]
    fn scrolling_back_to_the_bottom_keeps_the_drag_alive() {
        use alacritty_terminal::index::{Line, Side};
        use alacritty_terminal::selection::SelectionType;
        let (session, _) =
            Session::headless(TermSize { cols: 20, rows: 10 }, crate::test_proxy(), 0);
        {
            let mut t = session.test_term();
            let mut processor: Processor = Processor::new();
            for i in 0..30 {
                processor.advance(&mut *t, format!("line {i}\r\n").as_bytes());
            }
        }
        let anchor = session.start_selection(SelectionType::Simple, 5, 3, Side::Left);
        session.extend_selection_drag(5, 6, Side::Left, None);
        session.scroll_display_by(3);
        assert_eq!(session.scroll_facts().offset, 3);
        session.extend_selection_drag(2, 0, Side::Left, None);
        // back to the bottom, then extend at viewport row 8
        session.scroll_display_by(-3);
        assert_eq!(session.scroll_facts().offset, 0, "back at the bottom");
        session.extend_selection_drag(8, 3, Side::Left, None);
        let sel = session.selection().expect("the selection is still live");
        let t = session.test_term();
        let range = sel.to_range(&t).expect("a multi-line range");
        assert_eq!(range.start, anchor);
        assert_eq!(range.end.line, Line(8));
    }

    use alacritty_terminal::event::VoidListener;

    #[test]
    fn find_locates_the_first_full_match() {
        let esc = |s: &str| s.replace('E', "\x1b").into_bytes();
        assert_eq!(find(&esc("abE]52;x"), &esc("E]52;")), Some(2));
        assert_eq!(
            find(&esc("EEE]5E]52;"), &esc("E]52;")),
            Some(5),
            "repeated first bytes"
        );
        assert_eq!(
            find(&esc("xE]52"), &esc("E]52;")),
            None,
            "cut short at the end"
        );
        assert_eq!(find(b"ab", b"abc"), None, "needle longer than the haystack");
        assert_eq!(
            find(&esc("E]52;"), &esc("E]52;")),
            Some(0),
            "the whole haystack"
        );
        assert_eq!(find(b"", b"a"), None);
        assert_eq!(find(b"abc", b""), None);
    }

    fn test_term() -> (Term<VoidListener>, Processor, SessionMeta, Vec<u8>) {
        let size = TermSize { cols: 40, rows: 6 };
        // An empty nonce trusts nothing. Tests that want a prompt mark
        // carry this value in the OSC 133 payload.
        let meta = SessionMeta {
            prompt_nonce: "n0nce".into(),
            ..SessionMeta::default()
        };
        (
            Term::new(Config::default(), &size, VoidListener),
            Processor::new(),
            meta,
            Vec::new(),
        )
    }

    const BSU: &[u8] = b"\x1b[?2026h";

    fn first_row(t: &Term<VoidListener>) -> String {
        let row = &t.grid()[alacritty_terminal::index::Line(0)];
        (0..t.columns())
            .map(|c| row[Column(c)].c)
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn a_sync_update_without_its_end_is_held_until_the_deadline() {
        let (mut t, mut p, mut meta, _) = test_term();
        p.advance(&mut t, BSU);
        p.advance(&mut t, b"held");
        let deadline = p.sync_timeout().sync_timeout().expect("BSU set a deadline");
        let early = deadline - std::time::Duration::from_millis(1);
        assert_eq!(
            expire_sync_update(&mut p, &mut t, &mut meta, early),
            Some(deadline)
        );
        assert_eq!(first_row(&t), "", "nothing is drawn before the deadline");
    }

    #[test]
    fn a_sync_update_without_its_end_is_flushed_after_the_deadline() {
        let (mut t, mut p, mut meta, _) = test_term();
        p.advance(&mut t, BSU);
        p.advance(&mut t, b"frozen");
        let deadline = p.sync_timeout().sync_timeout().unwrap();
        assert_eq!(
            expire_sync_update(&mut p, &mut t, &mut meta, deadline),
            None
        );
        assert_eq!(first_row(&t), "frozen");
        // the parser is out of the update: later bytes draw at once
        p.advance(&mut t, b"!");
        assert_eq!(first_row(&t), "frozen!");
        assert_eq!(p.sync_timeout().sync_timeout(), None);
    }

    struct Watched {
        t: Arc<FairMutex<Term<VoidListener>>>,
        p: Arc<Mutex<Processor>>,
        tx: mpsc::Sender<Instant>,
        handle: std::thread::JoinHandle<()>,
        flushed: mpsc::Receiver<ChunkOutput>,
    }

    fn watched() -> Watched {
        let (t, p, meta, _) = test_term();
        let (t, p) = (Arc::new(FairMutex::new(t)), Arc::new(Mutex::new(p)));
        let meta = Arc::new(Mutex::new(meta));
        let (flushed_tx, flushed) = mpsc::channel();
        let (tx, handle) = spawn_sync_watchdog(
            Arc::clone(&t),
            Arc::clone(&meta),
            Arc::clone(&p),
            Arc::default(),
            move |out| {
                let _ = flushed_tx.send(out);
            },
        );
        Watched {
            t,
            p,
            tx,
            handle,
            flushed,
        }
    }

    impl Watched {
        /// The reader's side: feed under the locks, then report the deadline.
        fn feed(&self, b: &[u8]) -> Option<Instant> {
            let mut t = self.t.lock();
            let mut p = self.p.lock_or_recover();
            p.advance(&mut *t, b);
            let deadline = p.sync_timeout().sync_timeout();
            if let Some(d) = deadline {
                self.tx.send(d).unwrap();
            }
            deadline
        }

        fn row(&self) -> String {
            first_row(&self.t.lock())
        }

        fn wait_for(&self, text: &str) {
            let give_up = Instant::now() + std::time::Duration::from_secs(5);
            while self.row() != text {
                let left = give_up.saturating_duration_since(Instant::now());
                assert!(
                    self.flushed.recv_timeout(left).is_ok(),
                    "no flush drew {text:?}"
                );
            }
        }
    }

    #[test]
    fn the_watchdog_flushes_a_stalled_update_with_no_further_output() {
        let w = watched();
        w.feed(b"\x1b[?2026hstalled");
        assert_eq!(w.row(), "");
        w.wait_for("stalled");
    }

    #[test]
    fn the_watchdog_waits_for_a_deadline_a_second_begin_moved() {
        let w = watched();
        let first = w.feed(BSU).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        // a second BSU inside the update restarts its 150 ms
        let second = w.feed(b"\x1b[?2026hlate").unwrap();
        assert!(second > first);
        std::thread::sleep(
            first.saturating_duration_since(Instant::now()) + std::time::Duration::from_millis(20),
        );
        // read, then look at the clock: a read before the moved deadline
        // must still be empty, whatever the scheduler did
        let row = w.row();
        if Instant::now() < second {
            assert_eq!(row, "", "flushed at the first deadline");
        }
        w.wait_for("late");
    }

    #[test]
    fn the_watchdog_ends_with_the_reader() {
        let Watched { tx, handle, .. } = watched();
        drop(tx);
        handle.join().expect("the watchdog exits cleanly");
    }

    fn screen_has(t: &Term<VoidListener>, needle: &str) -> bool {
        let mut text = String::new();
        for line in 0..t.screen_lines() {
            let row = &t.grid()[alacritty_terminal::index::Line(line as i32)];
            for col in 0..t.columns() {
                text.push(row[Column(col)].c);
            }
        }
        text.contains(needle)
    }

    #[test]
    fn output_triggers_scan_only_new_lines() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"first ERROR line\r\n",
        );
        assert!(screen_has(&t, "ERROR"), "text must reach the grid");
        assert_eq!(new_output(&t, &mut meta), "first ERROR line\n");
        assert_eq!(new_output(&t, &mut meta), "", "every line once");
        // a line that is not finished waits for its end
        let mut feed = |t: &mut Term<VoidListener>, meta: &mut SessionMeta, bytes: &[u8]| {
            process_chunk(&mut p, t, meta, &mut carry, bytes);
            new_output(t, meta)
        };
        assert_eq!(feed(&mut t, &mut meta, b"all "), "");
        assert_eq!(feed(&mut t, &mut meta, b"good\r\n"), "all good\n");
        // a full-screen program is not read, nor is the history again after it
        assert_eq!(feed(&mut t, &mut meta, b"\x1b[?1049hERROR\r\n\r\n"), "");
        assert_eq!(feed(&mut t, &mut meta, b"\x1b[?1049l"), "");
        // and it goes on once the history is full
        let limit = t.grid().history_limit();
        for i in 0..limit + 50 {
            let line = format!("line {i}");
            let new = feed(&mut t, &mut meta, format!("{line}\r\n").as_bytes());
            assert_eq!(new.trim_end(), line);
        }
        assert_eq!(t.grid().history_size(), limit);
        assert!(meta.evicted > 0);
    }

    fn grid_chars(t: &Term<VoidListener>) -> String {
        let mut text = String::new();
        for line in 0..t.screen_lines() {
            let row = &t.grid()[alacritty_terminal::index::Line(line as i32)];
            for col in 0..t.columns() {
                let cell = &row[Column(col)];
                let fg = &cell.fg;
                let ch = cell.c;
                text.push_str(&format!("{fg:?}:{ch}"));
            }
            text.push('\n');
        }
        let cur = t.grid().cursor.point;
        let line = cur.line.0;
        let col = cur.column.0;
        text.push_str(&format!("@{line}:{col}"));
        text
    }

    /// Ctrl+F: literal search from the bottom of the grid upward.
    fn search_has(t: &mut Term<VoidListener>, query: &str) -> bool {
        use alacritty_terminal::index::{Direction, Line, Point, Side};
        use alacritty_terminal::term::search::RegexSearch;
        let Ok(mut rs) = RegexSearch::new(&regex_escape(query)) else {
            return false;
        };
        let origin = Point::new(
            Line(t.screen_lines() as i32 - 1),
            Column(t.columns().saturating_sub(1)),
        );
        t.search_next(&mut rs, origin, Direction::Left, Side::Right, None)
            .is_some()
    }

    #[test]
    fn echoed_output_stays_held_until_esu_or_the_sync_timeout() {
        // The reader path, not a bare `advance`: keystroke echo that
        // arrives inside an open update stays off the grid until ESU.
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026h");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"typed");
        assert!(!screen_has(&t, "typed"));
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026l");
        assert!(screen_has(&t, "typed"));
        assert!(p.sync_timeout().sync_timeout().is_none());

        // Same echo, ESU never arrives: the deadline flush shows it,
        // and no further byte is fed before that flush.
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026hecho");
        assert!(!screen_has(&t, "echo"));
        let deadline = p.sync_timeout().sync_timeout().expect("open update");
        assert_eq!(
            expire_sync_update(
                &mut p,
                &mut t,
                &mut meta,
                deadline - std::time::Duration::from_millis(1),
            ),
            Some(deadline)
        );
        assert!(!screen_has(&t, "echo"));
        assert_eq!(
            expire_sync_update(&mut p, &mut t, &mut meta, deadline),
            None
        );
        assert!(screen_has(&t, "echo"));
    }

    #[test]
    fn forced_flush_recomputes_scp_and_saved_cursor_on_the_right_row() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        meta.running_cmd = "app".into();
        // A save outside the update. Applying DECSC too early would leave
        // this point in place; applying SCP against this cursor (row 4,
        // column 4) would stamp row 5 instead of the held motion's row.
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[5;5H\x1b7");
        assert_eq!(t.grid().saved_cursor.point.line.0, 4);
        assert_eq!(t.grid().saved_cursor.point.column.0, 4);
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b[?2026h\x1b[1;1H\x1b7\r\n\x1b[2 kMARK\x1b8",
        );
        assert_eq!(t.grid().saved_cursor.point.line.0, 4);
        assert_eq!(
            meta.bidi.direction_at(1),
            crate::bidi_ctl::ParagraphDir::Default
        );
        assert!(!screen_has(&t, "MARK"));
        let deadline = p.sync_timeout().sync_timeout().expect("open update");
        assert_eq!(
            expire_sync_update(&mut p, &mut t, &mut meta, deadline),
            None
        );
        assert_eq!(
            meta.bidi.direction_at(0),
            crate::bidi_ctl::ParagraphDir::Default
        );
        assert_eq!(
            meta.bidi.direction_at(1),
            crate::bidi_ctl::ParagraphDir::Rtl
        );
        let mark = &t.grid()[alacritty_terminal::index::Line(1)];
        assert_eq!(mark[Column(0)].c, 'M');
        assert_eq!(t.grid().cursor.point.line.0, 0);
        assert_eq!(t.grid().cursor.point.column.0, 0);
        assert_eq!(t.grid().saved_cursor.point.line.0, 0);
        assert_eq!(t.grid().saved_cursor.point.column.0, 0);
    }

    #[test]
    fn a_finished_sync_pair_matches_the_bytes_without_the_bracket() {
        let paired = b"A\x1b[31m\x1b[?2026h\x1b[32mB\x1b[0mC\x1b[?2026lD";
        let plain = b"A\x1b[31m\x1b[32mB\x1b[0mCD";
        let (mut with, mut pw, mut mw, mut cw) = test_term();
        let (mut without, mut po, mut mo, mut co) = test_term();
        process_chunk(&mut pw, &mut with, &mut mw, &mut cw, paired);
        process_chunk(&mut po, &mut without, &mut mo, &mut co, plain);
        assert!(pw.sync_timeout().sync_timeout().is_none());
        assert!(mw.sync_bidi.is_empty());
        assert_eq!(grid_chars(&with), grid_chars(&without));
    }

    #[test]
    fn scrollback_and_search_work_while_a_sync_is_open() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        for i in 0..12 {
            let line = format!("row{i} needle\r\n");
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, line.as_bytes());
        }
        assert!(t.grid().history_size() > 0);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026hHIDDEN");
        assert!(p.sync_timeout().sync_timeout().is_some());
        assert!(!screen_has(&t, "HIDDEN"));
        assert!(search_has(&mut t, "needle"), "Ctrl+F still sees the grid");
        assert!(!search_has(&mut t, "HIDDEN"));
        let before = t.grid().display_offset();
        t.scroll_display(Scroll::Delta(2));
        assert!(t.grid().display_offset() > before);
        assert!(search_has(&mut t, "needle"));
        t.scroll_display(Scroll::Bottom);
        assert_eq!(t.grid().display_offset(), 0);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026l");
        assert!(screen_has(&t, "HIDDEN"));
        assert!(search_has(&mut t, "HIDDEN"));
    }

    /// Counting evicted lines parks the view one line up while a read is
    /// parsed. A read that opened the alternate screen left the primary one
    /// parked: after `less` or `vim` the view stood still while output went on
    /// below it, and every mark moved by the length of the scrollback.
    #[test]
    fn leaving_the_alternate_screen_follows_the_output_again() {
        for one_read in [false, true] {
            let (mut t, mut p, mut meta, mut carry) = test_term();
            let mut feed = |t: &mut Term<VoidListener>, bytes: &[u8]| {
                process_chunk(&mut p, t, &mut meta, &mut carry, bytes);
                meta.evicted
            };
            for i in 0..12 {
                feed(&mut t, format!("row{i}\r\n").as_bytes());
            }
            let history = t.grid().history_size();
            assert!(history > 0);
            let evicted = if one_read {
                feed(&mut t, b"\x1b[?1049h\x1b[2JFULL\x1b[?1049l")
            } else {
                assert_eq!(feed(&mut t, b"\x1b[?1049h\x1b[2JFULL"), 0, "entering");
                feed(&mut t, b"\x1b[?1049l")
            };
            assert_eq!(evicted, 0, "nothing was dropped");
            assert_eq!(t.grid().history_size(), history);
            assert_eq!(t.grid().display_offset(), 0, "the view is at the bottom");
            feed(&mut t, b"after\r\nleaving");
            assert_eq!(t.grid().display_offset(), 0);
            assert!(screen_has(&t, "leaving"));
        }
    }

    /// A view the user scrolled up stays where it was across `less`.
    #[test]
    fn a_scrolled_view_survives_the_alternate_screen() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        for i in 0..20 {
            let line = format!("row{i}\r\n");
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, line.as_bytes());
        }
        t.scroll_display(Scroll::Delta(3));
        for bytes in [&b"\x1b[?1049hFULL"[..], b"more", b"\x1b[?1049l"] {
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, bytes);
        }
        assert_eq!(t.grid().display_offset(), 3);
        assert_eq!(meta.evicted, 0);
    }

    /// Lines that leave a full scrollback count, also when the read that
    /// pushes them out closes the alternate screen first.
    #[test]
    fn lines_dropped_in_the_read_that_leaves_the_alternate_screen_count() {
        let run = |alt: bool| {
            let (mut t, mut p, mut meta, mut carry) = test_term();
            t.set_options(alacritty_terminal::term::Config {
                scrolling_history: 10,
                ..Default::default()
            });
            let mut feed =
                |bytes: &[u8]| process_chunk(&mut p, &mut t, &mut meta, &mut carry, bytes);
            feed("x\r\n".repeat(60).as_bytes());
            if alt {
                feed(b"\x1b[?1049h");
            }
            let mut last = if alt {
                b"\x1b[?1049l".to_vec()
            } else {
                Vec::new()
            };
            last.extend_from_slice(b"y\r\ny\r\ny\r\n");
            feed(&last);
            meta.evicted
        };
        assert!(run(false) > 0);
        assert_eq!(run(true), run(false));
    }

    fn screen_flat(t: &Term<VoidListener>) -> String {
        let mut text = String::new();
        for line in 0..t.screen_lines() {
            let row = &t.grid()[alacritty_terminal::index::Line(line as i32)];
            for col in 0..t.columns() {
                text.push(row[Column(col)].c);
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn an_update_too_long_to_hold_leaves_the_mirror() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        meta.running_cmd = "app".into();
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026h");
        let part = vec![b'A'; 1 << 16];
        let mut last = part.clone();
        last.extend_from_slice(b"\x1b[?2026hBBBBBBBBBB");
        for _ in 0..40 {
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, &last);
            assert_eq!(meta.sync_mirror.len(), p.sync_bytes_count());
        }
    }

    #[test]
    fn esu_then_bsu_in_one_chunk_does_not_replay_the_old_frame() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        meta.running_cmd = "app".into();
        // Ten bytes, so a new ten-byte buffer does not change the count.
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b[?2026hAAAAAAAAAA",
        );
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b[?2026l\x1b[?2026hBBBBBBBBBB",
        );
        assert!(
            screen_flat(&t).contains("AAAAAAAAAA"),
            "closing the first frame paints it"
        );
        assert!(
            !screen_flat(&t).contains("BBBBBBBBBB"),
            "the new frame stays held"
        );
        assert!(
            !meta.sync_mirror.windows(10).any(|w| w == b"AAAAAAAAAA"),
            "the mirror dropped the old frame"
        );
        assert!(
            meta.sync_mirror.windows(10).any(|w| w == b"BBBBBBBBBB"),
            "the mirror kept the new frame"
        );
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[2 k");
        let deadline = p.sync_timeout().sync_timeout().expect("second frame");
        assert_eq!(
            expire_sync_update(&mut p, &mut t, &mut meta, deadline),
            None
        );
        let flat = screen_flat(&t);
        assert_eq!(
            flat.matches("AAAAAAAAAA").count(),
            1,
            "the old frame was not replayed"
        );
        assert_eq!(
            flat.matches("BBBBBBBBBB").count(),
            1,
            "the new frame is intact"
        );
        assert!(flat.contains("AAAAAAAAAABBBBBBBBBB"));
        assert_eq!(
            meta.bidi.direction_at(1),
            crate::bidi_ctl::ParagraphDir::Rtl
        );
    }

    #[test]
    fn esu_while_scp_is_deferred_does_not_draw_the_frame_twice() {
        // No CUP: a second draw continues after the first and the row
        // becomes ABAB. Home would paint the copy on top of the original.
        let (mut t, mut p, mut meta, mut carry) = test_term();
        meta.running_cmd = "app".into();
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026hAB");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[2 k");
        assert_eq!(meta.sync_bidi.len(), 1, "the mark waits for the flush");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026l");
        let row = &t.grid()[alacritty_terminal::index::Line(0)];
        let text: String = (0..8).map(|c| row[Column(c)].c).collect();
        assert_eq!(text, "AB      ");
        assert_eq!(
            meta.bidi.direction_at(0),
            crate::bidi_ctl::ParagraphDir::Default
        );
        assert_eq!(
            meta.bidi.direction_at(1),
            crate::bidi_ctl::ParagraphDir::Rtl
        );
    }

    #[test]
    fn forced_flush_keeps_an_arabic_line_with_its_scp_mark() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        meta.running_cmd = "app".into();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            "\x1b[?2026h\r\n\x1b[2 kمرحبا".as_bytes(),
        );
        let deadline = p.sync_timeout().sync_timeout().expect("open update");
        assert_eq!(
            expire_sync_update(&mut p, &mut t, &mut meta, deadline),
            None
        );
        let row = &t.grid()[alacritty_terminal::index::Line(1)];
        let text: String = (0..5).map(|c| row[Column(c)].c).collect();
        assert_eq!(text, "مرحبا");
        assert_eq!(
            meta.bidi.direction_at(1),
            crate::bidi_ctl::ParagraphDir::Rtl
        );
        assert_eq!(
            meta.bidi.direction_at(0),
            crate::bidi_ctl::ParagraphDir::Default
        );
    }

    #[test]
    fn forced_flush_after_resize_stamps_scp_on_the_new_grid() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        meta.running_cmd = "app".into();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b[?2026hHELLO\r\n",
        );
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[2 k");
        // Same order as Session::resize: reflow, then drop stamps that
        // named the old rows. The flush recomputes the mark.
        t.resize(TermSize { cols: 20, rows: 10 });
        meta.bidi_mut().on_resize();
        let deadline = p.sync_timeout().sync_timeout().expect("open update");
        assert_eq!(
            expire_sync_update(&mut p, &mut t, &mut meta, deadline),
            None
        );
        let flat = screen_flat(&t);
        assert_eq!(flat.matches("HELLO").count(), 1);
        assert_eq!(
            meta.bidi.direction_at(1),
            crate::bidi_ctl::ParagraphDir::Rtl
        );
    }

    #[test]
    fn ris_is_flagged_even_when_focus_mode_comes_back() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        // RIS, then 1004 in the same read. The final mode has focus
        // reporting; the router still has to forget the previous CSI I.
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1bc\x1b[?1004h");
        assert!(meta.saw_ris);
        assert!(t.mode().contains(TermMode::FOCUS_IN_OUT));
    }

    /// The scanners step over inert sequences together (`esc::next_live`).
    /// Each must still answer as if it had looked at every position.
    #[test]
    fn scanners_that_skip_inert_sequences_miss_nothing() {
        let pieces: &[&[u8]] = &[
            b"text ",
            "عربي ".as_bytes(),
            b"\x1b[31m",
            b"\x1b[38;5;196m",
            b"\x1b[5;10H",
            b"\x1b[>4;1m",
            b"\x1bc",
            b"\x1b\x00c",
            b"\x1b[?1049h",
            b"\x1b[?47;1l",
            b"\x1b[2J",
            b"\x1b[K",
            b"\x1b[?u",
            b"\x1b[>1u",
            b"\x1b[?\x00u",
            b"\x1b]0;t\x07",
            b"\x1b",
            b"[",
            b"3",
            b"\x18",
            b"h",
        ];
        let mut rng = 0xB1A5_u64;
        let mut next = move |n: usize| {
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((rng >> 33) as usize) % n
        };
        let (mut ris, mut alt, mut kitty) = (0, 0, 0);
        for _ in 0..3000 {
            let data: Vec<u8> = (0..1 + next(8))
                .flat_map(|_| pieces[next(pieces.len())].iter().copied())
                .collect();
            let every = || 0..data.len();
            let want = every().any(|i| ris_at(&data, i).is_some());
            assert_eq!(contains_ris(&data), want, "RIS in {data:?}");
            ris += usize::from(want);

            let want = every().any(|i| {
                data[i..].starts_with(b"\x1b[") && matches!(scan_csi_alt(&data, i), Some((_, true)))
            });
            assert_eq!(
                contains_alt_screen_csi(&data),
                want,
                "alt screen in {data:?}"
            );
            alt += usize::from(want);

            let want = every().find(|&i| kitty_seq_at(&data, i).is_some());
            assert_eq!(
                next_kitty_seq(&data, 0),
                want.unwrap_or(data.len()),
                "kitty in {data:?}"
            );
            kitty += usize::from(want.is_some());
        }
        assert!(
            ris > 100 && alt > 100 && kitty > 100,
            "the streams must contain the sequences: {ris} {alt} {kitty}"
        );
    }

    #[test]
    fn carry_holds_back_split_sequences() {
        // split CSI
        assert_eq!(incomplete_tail_start(b"abc\x1b[1;5"), 3);
        // complete CSI: nothing carried
        let csi = b"abc\x1b[1;5C";
        assert_eq!(incomplete_tail_start(csi), csi.len());
        // unterminated OSC: carried from its opener
        assert_eq!(incomplete_tail_start(b"xy\x1b]133;"), 2);
        // OSC ending in a bare ESC (split ESC-\ terminator): from the opener
        assert_eq!(incomplete_tail_start(b"xy\x1b]9;9;C:\\U\x1b"), 2);
        // BEL-terminated OSC is complete
        let done = b"xy\x1b]133;A\x07z";
        assert_eq!(incomplete_tail_start(done), done.len());
        // plain text carries nothing
        assert_eq!(incomplete_tail_start(b"hello"), 5);
    }

    #[test]
    fn osc133_split_across_reads_still_marks_the_prompt() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"PS> \x1b]133;");
        assert!(!meta.at_prompt, "marker not complete yet");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"B;n0nce\x07");
        assert!(meta.at_prompt);
        assert_eq!(meta.prompt_col, Some(4)); // input begins after "PS> "
    }

    #[test]
    fn osc133_with_no_payload_does_not_panic() {
        // The terminator right after `133;` left the exit-code slice
        // starting one past its end, and any program could kill the
        // pane's reader thread with these bytes.
        for seq in [
            &b"\x1b]133;\x07"[..],
            b"\x1b]133;\x1b\\",
            b"x\x1b]133;\x07y",
        ] {
            let marks = find_osc133(seq, "");
            assert_eq!(marks.len(), 1, "{seq:?}");
            let (s, e, _, exit, _) = marks[0];
            assert!(s < e && e <= seq.len(), "{seq:?}");
            assert_eq!(exit, None, "{seq:?}");
        }
        // the full path a PTY read takes, with output after the mark
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]133;\x07ok");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]133;\x1b\\ok");
        // a normal D mark still reads its exit code
        let marks = find_osc133(b"\x1b]133;D;3\x07", "");
        assert_eq!(marks[0].3, Some(3));
    }

    #[test]
    fn osc133_ended_by_a_bare_esc_does_not_swallow_output() {
        // vte ends an OSC at any ESC. A mark left open that way must not
        // stretch to a later BEL and hide the text in between.
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;A\x1b[31mX\x07",
        );
        let row = &t.grid()[alacritty_terminal::index::Line(0)];
        assert_eq!(row[Column(0)].c, 'X');
    }

    #[test]
    fn command_capture_reads_the_typed_line() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"> \x1b]133;B;n0nce\x07",
        );
        // the shell echoes what the user typed
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"claude --continue");
        capture_command_core(&t, &mut meta);
        assert_eq!(meta.running_cmd, "claude --continue");
        assert!(!meta.at_prompt);
        // OSC 133 D (command finished) clears it
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;D;0;n0nce\x07",
        );
        assert!(meta.running_cmd.is_empty());
        let history = meta.commands.unique_recent(1);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].command, "claude --continue");
        assert_eq!(history[0].exit, Some(0));
    }

    /// The suggestions keep what cmd or a proven prompt was given, and not
    /// what is entered while a program runs in cmd, whatever marks it prints.
    #[test]
    fn suggestions_keep_only_what_the_shell_was_given() {
        const CMD: &str = "\x1b]133;A\x1b\\C:\\>\x1b]133;B;cwd=C:\\\x1b\\";
        const BARE: &str = "\x1b]133;A\x07$ \x1b]133;B\x07";
        const PROVEN: &str = "\x1b]133;A;n0nce\x07PS> \x1b]133;B;n0nce\x07";
        for (prompt, busy, kept) in [
            (CMD, false, true),
            (CMD, true, false),
            (BARE, false, false),
            (BARE, true, false),
            (PROVEN, false, true),
            (PROVEN, true, true),
        ] {
            let (mut t, mut p, mut meta, mut carry) = test_term();
            let bytes = format!("{prompt}git status");
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, bytes.as_bytes());
            let (term, meta) = (FairMutex::new(t), Mutex::new(meta));
            capture_command(&term, &meta, || busy, false);
            let meta = meta.lock_or_recover();
            let typed: Vec<_> = meta.submitted.iter().map(|e| e.typed.as_str()).collect();
            let expected: &[&str] = if kept { &["git status"] } else { &[] };
            assert_eq!(typed, expected, "{prompt:?} busy: {busy}");
            // the rest of what Enter does is as before
            assert_eq!(meta.closing_ends(), "git status");
        }
    }

    #[test]
    fn command_capture_keeps_wrapped_claude_commands() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"PS C:\\a-very-long-directory> \x1b]133;B;n0nce\x07",
        );
        let command = format!("claude --safe-mode {}", "x".repeat(90));
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, command.as_bytes());
        capture_command_core(&t, &mut meta);
        assert_eq!(meta.running_cmd, command);
        assert!(crate::bidi::cmd_is_claude(&meta.running_cmd));
    }

    #[test]
    fn interactive_claude_cleans_shell_prefix_once_after_new_header() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"Claude Code vOLD\r\n> \x1b]133;B;n0nce\x07claude",
        );
        capture_command_core(&t, &mut meta);
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\r\n\x1b[?2004hloading",
        );
        assert!(!ev.clean_claude, "an old header must not trigger cleanup");
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\r\nClaude Co");
        assert!(!ev.clean_claude);
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"de v2.1.311");
        assert!(ev.clean_claude);
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\r\nClaude Code v2.1.311",
        );
        assert!(!ev.clean_claude, "cleanup must never loop on redraw");

        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"> \x1b]133;B;n0nce\x07claude --print hello",
        );
        capture_command_core(&t, &mut meta);
        assert!(meta.clean_claude_after.is_none());
    }

    #[test]
    fn resumed_claude_cleans_shell_prefix_without_a_startup_header() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"PS> \x1b]133;B;n0nce\x07claude --resume test-session",
        );
        capture_command_core(&t, &mut meta);
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            "\r\n\x1b[?2004hResumed conversation\r\n──────────\r\n>\u{a0}".as_bytes(),
        );
        assert!(
            ev.clean_claude,
            "a resumed input frame must not require a version banner"
        );
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b" redraw");
        assert!(!ev.clean_claude, "redraw is requested only once");
    }

    /// cmd's marks have no nonce, and Claude's Arabic was drawn reversed
    /// there. The command behind them decides the drawing and nothing else.
    #[test]
    fn claude_is_recognised_at_a_cmd_prompt_without_trusting_it() {
        const PROMPT: &[u8] = b"\r\n\x1b]133;A\x1b\\C:\\>\x1b]133;B\x1b\\";
        let run = |typed: &[u8]| {
            let (mut t, mut p, mut meta, mut carry) = test_term();
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, PROMPT);
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, typed);
            capture_command_core(&t, &mut meta);
            (t, p, meta, carry)
        };
        for other in [
            &b"wsl"[..],
            b"ssh box",
            b"vim claude.py",
            b"git log claude",
            b"",
        ] {
            assert!(!run(other).2.claude_running(), "{other:?}");
        }
        let (mut t, mut p, mut meta, mut carry) = run(b"claude --continue");
        assert!(meta.claude_running());
        assert_eq!(meta.claude_from_abs, Some(2), "the row below the prompt");
        assert!(meta.running_cmd.is_empty() && !meta.at_prompt && !meta.cmd_pending);
        assert!(
            meta.clean_claude_after.is_none(),
            "no key is sent on a hint"
        );
        // Enter inside Claude changes nothing; the next prompt ends it
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\r\nvim");
        capture_command_core(&t, &mut meta);
        assert!(meta.claude_running());
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, PROMPT);
        assert!(!meta.claude_running());
        assert_eq!(meta.claude_from_abs, None);
    }

    /// Closing a cmd pane with a program in it asks first: cmd's marks prove
    /// nothing, but they do say that a command was typed and is not back.
    #[test]
    fn closing_asks_about_a_command_typed_at_a_cmd_prompt() {
        const PROMPT: &[u8] = b"\r\n\x1b]133;A\x1b\\C:\\>\x1b]133;B\x1b\\";
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let mut feed = |t: &mut _, meta: &mut _, b: &[u8]| {
            process_chunk(&mut p, t, meta, &mut carry, b);
        };
        feed(&mut t, &mut meta, PROMPT);
        assert_eq!(meta.closing_ends(), "", "an idle prompt");
        capture_command_core(&t, &mut meta);
        assert_eq!(meta.closing_ends(), "", "Enter on an empty line");
        for typed in ["claude --continue", "npm run dev"] {
            feed(&mut t, &mut meta, PROMPT);
            feed(&mut t, &mut meta, typed.as_bytes());
            assert_eq!(meta.closing_ends(), "", "typed, not entered");
            capture_command_core(&t, &mut meta);
            // Enter inside the program changes nothing
            feed(&mut t, &mut meta, b"\r\nanswer");
            capture_command_core(&t, &mut meta);
            assert_eq!(meta.closing_ends(), typed);
            assert!(meta.running_cmd.is_empty(), "and nothing is trusted");
            feed(&mut t, &mut meta, PROMPT);
            assert_eq!(meta.closing_ends(), "", "the prompt is back");
        }
        // a proven command wins over a hint
        meta.unproven_cmd = "hint".into();
        meta.running_cmd = "proven".into();
        assert_eq!(meta.closing_ends(), "proven");
    }

    /// Claude's Arabic rows stay readable after it leaves: they turn logical
    /// when the prompt comes back, and nothing the shell wrote is touched.
    #[test]
    fn claudes_rows_turn_logical_when_the_prompt_returns() {
        let text = |t: &Term<_>, line: i32| -> String {
            let row = &t.grid()[alacritty_terminal::index::Line(line)];
            let s: String = (0..t.columns()).map(|c| row[Column(c)].c).collect();
            s.trim_end().to_string()
        };
        let claude = "\r\n● test ملاعلاب ابحرم\r\nplain\r\n".as_bytes();
        // (prompt before, prompt after): cmd's marks carry no nonce
        let cmd = &b"\x1b]133;A\x07C:\\>\x1b]133;B\x07"[..];
        let ps = &b"\x1b]133;D;0;n0nce\x07\x1b]133;A;n0nce\x07> \x1b]133;B;n0nce\x07"[..];
        for prompt in [cmd, ps] {
            let (mut t, mut p, mut meta, mut carry) = test_term();
            let mut feed = |t: &mut _, meta: &mut _, b: &[u8]| {
                process_chunk(&mut p, t, meta, &mut carry, b);
            };
            // the shell's own logical Arabic, above Claude
            feed(&mut t, &mut meta, "مرحبا\r\n".as_bytes());
            feed(&mut t, &mut meta, prompt);
            feed(&mut t, &mut meta, b"claude");
            capture_command_core(&t, &mut meta);
            feed(&mut t, &mut meta, claude);
            assert!(meta.claude_running());
            assert_eq!(text(&t, 2), "● test ملاعلاب ابحرم");
            feed(&mut t, &mut meta, prompt);
            assert!(!meta.claude_running());
            assert_eq!(text(&t, 0), "مرحبا");
            assert_eq!(text(&t, 2), "● مرحبا بالعالم test");
            // once: a later prompt does not turn it back
            feed(&mut t, &mut meta, b"\r\n");
            feed(&mut t, &mut meta, prompt);
            assert_eq!(text(&t, 2), "● مرحبا بالعالم test");
        }
        // a mark without the nonce does not end a claude of our own prompt
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let mut feed = |t: &mut _, meta: &mut _, b: &[u8]| {
            process_chunk(&mut p, t, meta, &mut carry, b);
        };
        feed(&mut t, &mut meta, ps);
        feed(&mut t, &mut meta, b"claude");
        capture_command_core(&t, &mut meta);
        feed(&mut t, &mut meta, claude);
        feed(&mut t, &mut meta, b"\x1b]133;A\x07");
        assert!(meta.claude_running());
        assert_eq!(text(&t, 1), "● test ملاعلاب ابحرم");
    }

    #[test]
    fn rows_shown_as_they_are_stay_as_they_are() {
        use crate::bidi_ctl::BidiReorder::{AltOff, Full, Off};
        assert!(restores_on_its_own(0, None));
        assert!(restores_on_its_own(0, Some(AltOff)));
        assert!(!restores_on_its_own(0, Some(Off)));
        assert!(!restores_on_its_own(FOLLOW_NO_BIDI, None));
        assert!(restores_on_its_own(FOLLOW_NO_BIDI, Some(Full)));
        assert!(!restores_on_its_own(FOLLOW_MANUAL, Some(Full)));
        // the log follows what the window shows, the manual switch included
        let mut meta = SessionMeta {
            claude_from_abs: Some(7),
            ..SessionMeta::default()
        };
        let all = FOLLOW_MANUAL | FOLLOW_ALL;
        assert_eq!(logged_claude_from(0, &meta), Some(7));
        assert_eq!(logged_claude_from(FOLLOW_NO_BIDI, &meta), None);
        assert_eq!(logged_claude_from(FOLLOW_MANUAL, &meta), None);
        assert_eq!(logged_claude_from(all, &meta), Some(0));
        assert_eq!(logged_claude_from(all | FOLLOW_NO_BIDI, &meta), None);
        meta.bidi_reorder = Some(Off);
        assert_eq!(logged_claude_from(all, &meta), None);
    }

    /// While a command of our own prompt runs, a mark in its output is not
    /// a prompt, so what is typed to it cannot turn the drawing around.
    #[test]
    fn a_forged_mark_under_a_running_command_is_no_prompt() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let mut feed = |t: &mut _, meta: &mut _, b: &[u8]| {
            process_chunk(&mut p, t, meta, &mut carry, b);
        };
        feed(&mut t, &mut meta, b"> \x1b]133;B;n0nce\x07vim notes");
        capture_command_core(&t, &mut meta);
        feed(&mut t, &mut meta, b"\r\n\x1b]133;B\x07claude");
        capture_command_core(&t, &mut meta);
        assert!(!meta.claude_running());
        assert_eq!(meta.running_cmd, "vim notes");
    }

    /// The whole Claude-mode enabling chain, GUI-free: prompt mark, typed
    /// command captured off the screen, alternate screen entered — the two
    /// conditions claude_active() checks are both true.
    #[test]
    fn claude_pipeline_end_to_end() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"> \x1b]133;B;n0nce\x07",
        );
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"claude");
        capture_command_core(&t, &mut meta);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049h");
        assert!(t.mode().contains(TermMode::ALT_SCREEN));
        assert!(crate::bidi::cmd_is_claude(&meta.running_cmd));
        // leaving the TUI: alt screen off, D mark clears the command
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b[?1049l\x1b]133;D;0;n0nce\x07",
        );
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        assert!(meta.running_cmd.is_empty());
    }

    /// The eviction counter (EasyTer's dropped counter, alacritty edition):
    /// flood far past a tiny scrollback cap and verify marks stay anchored.
    /// A program that scrolls only the rows under its header, while the user
    /// reads the scrollback, puts nothing into the history. Counting that as
    /// evicted lines moved every mark, image and Claude row away from its
    /// text.
    #[test]
    fn scrolling_under_a_fixed_header_evicts_nothing() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let mut feed = |t: &mut Term<VoidListener>, meta: &mut SessionMeta, bytes: &[u8]| {
            process_chunk(&mut p, t, meta, &mut carry, bytes);
        };
        feed(&mut t, &mut meta, &b"line\r\n".repeat(20));
        t.scroll_display(Scroll::Delta(3));
        let history = t.grid().history_size();
        feed(
            &mut t,
            &mut meta,
            b"\x1b[2;6r\x1b[6;1Ha\r\nb\r\nc\r\nd\x1b[r",
        );
        assert_eq!(t.grid().history_size(), history);
        assert_eq!(t.grid().display_offset(), 3, "the reader's place is kept");
        assert_eq!(meta.evicted, 0);
    }

    /// The kept command, from the bytes a shell sends: `ps` with the nonce,
    /// cmd without. Six rows, so most of the output is in the scrollback.
    #[test]
    fn a_long_output_keeps_its_command_in_sight() {
        for nonce in [";n0nce", ""] {
            let (mut t, mut p, mut meta, mut carry) = test_term();
            let prompt =
                format!("\x1b]133;D;1{nonce}\x07\x1b]133;A{nonce}\x07> \x1b]133;B{nonce}\x07");
            let mut feed = |t: &mut Term<VoidListener>, meta: &mut SessionMeta, bytes: &[u8]| {
                process_chunk(&mut p, t, meta, &mut carry, bytes);
            };
            feed(&mut t, &mut meta, prompt.as_bytes());
            feed(&mut t, &mut meta, b"cargo build");
            capture_command_core(&t, &mut meta);
            feed(&mut t, &mut meta, b"\r\n");
            // rows 1 to 20 are the output, 21 the next prompt
            feed(&mut t, &mut meta, &b"out\r\n".repeat(20));
            feed(&mut t, &mut meta, prompt.as_bytes());

            let at = |top, oldest| sticky_command(&meta.marks, top, oldest);
            let kept = at(5, 0).expect("the command is above the view");
            assert_eq!((kept.abs, &*kept.cmd), (0, "cargo build"));
            assert_eq!(kept.exit, if nonce.is_empty() { None } else { Some(1) });
            assert_eq!(at(1, 0).map(|s| s.abs), Some(0), "its first output row");
            assert_eq!(at(0, 0), None, "its own row is in view");
            assert_eq!(at(5, 5), None, "nothing to scroll up to");
            let open = meta.unproven_prompt.map(|(abs, _)| abs);
            assert_eq!(last_output_range(&meta.marks, open), Some((1, 21)));

            // an empty Enter does not hide the command before it
            capture_command_core(&t, &mut meta);
            feed(&mut t, &mut meta, b"\r\n");
            feed(&mut t, &mut meta, prompt.as_bytes());
            let open = meta.unproven_prompt.map(|(abs, _)| abs);
            assert_eq!(last_output_range(&meta.marks, open), Some((1, 21)));
        }
    }

    /// cmd's prompt says where it stands, and Enter ends that: what an ssh
    /// or a WSL started there prints next is not cmd's prompt.
    #[test]
    fn a_cmd_prompt_reports_its_folder_until_enter() {
        use crate::awake::Work;
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let mut feed = |t: &mut Term<VoidListener>, meta: &mut SessionMeta, bytes: &[u8]| {
            process_chunk(&mut p, t, meta, &mut carry, bytes);
        };
        // cmd_setup, as cmd prints it
        let prompt =
            b"\x1b]133;A\x1b\\\x1b]9;9;C:\\repo\x1b\\C:\\repo>\x1b]133;B;cwd=C:\\repo\x1b\\";
        assert_eq!(meta.work(), Work::Unknown);
        feed(&mut t, &mut meta, prompt);
        assert_eq!(meta.work(), Work::Idle);
        assert_eq!(meta.prompt_cwd, Some((1, "C:\\repo".to_string())));
        assert_eq!(meta.cwd.as_deref(), Some("C:\\repo"));
        assert_eq!(meta.unproven_prompt, Some((0, 8)));
        feed(&mut t, &mut meta, b"ssh host");
        capture_command_core(&t, &mut meta);
        assert_eq!(meta.prompt_cwd, None);
        assert_eq!(meta.cmd_runs, "ssh host");
        // a Windows machine's PowerShell reports a folder too: its own
        feed(
            &mut t,
            &mut meta,
            b"\r\n\x1b]133;A\x07\x1b]9;9;C:\\repo\x07PS> \x1b]133;B\x07",
        );
        assert!(meta.unproven_prompt.is_some() && meta.prompt_cwd.is_none());
        assert_eq!(meta.closing_ends(), "", "the other prompt ended it");
        capture_command_core(&t, &mut meta);
        assert_eq!(meta.cmd_runs, "ssh host", "still in the ssh");
        assert_eq!(meta.work(), Work::Command, "whatever marks it prints");
        feed(&mut t, &mut meta, prompt);
        assert_eq!(meta.prompt_cwd.as_ref().map(|(n, _)| *n), Some(2));
        assert_eq!(meta.cmd_runs, "");
        assert_eq!(meta.work(), Work::Idle);
        // a folder Bayan does not take is still at cmd's own prompt
        capture_command_core(&t, &mut meta);
        assert_eq!(meta.work(), Work::Command, "no text could be read");
        let comma = b"\r\n\x1b]133;A\x1b\\C:\\a,b>\x1b]133;B;cwd=C:\\a,b\x1b\\";
        feed(&mut t, &mut meta, comma);
        assert_eq!(meta.prompt_cwd, None);
        assert_eq!(meta.work(), Work::Idle);
        feed(&mut t, &mut meta, b"build");
        capture_command_core(&t, &mut meta);
        assert_eq!(meta.work(), Work::Command);
        // Enter while it runs: the next command is typed already
        capture_command_core(&t, &mut meta);
        feed(&mut t, &mut meta, prompt);
        assert_eq!(meta.work(), Work::Command, "until somebody looks");
        meta.queued = false;
        assert_eq!(meta.work(), Work::Idle);
        assert!(several_lines(b"a\rb\r") && !several_lines(b"a\r"));
    }

    /// Typed ahead at a shell nobody can ask about: two looks, a second
    /// apart, and it counts as idle.
    #[cfg(windows)]
    #[test]
    fn a_command_typed_ahead_counts_until_two_looks_find_nothing() {
        use crate::awake::Work;
        let size = TermSize { cols: 40, rows: 6 };
        let (mut session, _written) = Session::headless(size, crate::test_proxy(), 993);
        let t0 = std::time::Instant::now();
        {
            let mut meta = session.test_meta();
            meta.unproven_prompt = Some((0, 4));
            meta.queued = true;
        }
        assert_eq!(session.look_ahead(t0), Some(t0 + LOOK_EVERY));
        assert_eq!(
            session.look_ahead(t0 + LOOK_EVERY / 2),
            Some(t0 + LOOK_EVERY)
        );
        assert_eq!(session.work(), Work::Command);
        assert_eq!(session.look_ahead(t0 + LOOK_EVERY), None);
        assert_eq!(session.work(), Work::Idle);
        // an old prompt of a rejoined session says nothing, a new one does
        session.rejoined();
        session.at_old_prompt();
        assert_eq!(session.work(), Work::Unknown);
        session.test_meta().prompts_drawn += 1;
        assert_eq!(session.work(), Work::Idle);
    }

    #[test]
    fn claude_is_never_kept_over_its_own_screen() {
        let mark = |cmd: &str| CmdMark {
            abs: 0,
            exit: None,
            out: Some(1),
            cmd: cmd.into(),
        };
        assert!(sticky_command(&[mark("vim claude.py")], 9, 0).is_some());
        assert_eq!(sticky_command(&[mark("claude")], 9, 0), None);
        assert_eq!(sticky_command(&[mark("")], 9, 0), None);
    }

    #[test]
    fn marks_survive_scrollback_eviction() {
        let size = TermSize { cols: 20, rows: 4 };
        let config = Config {
            scrolling_history: 8,
            ..Config::default()
        };
        let mut t = Term::new(config, &size, VoidListener);
        let mut p: Processor = Processor::new();
        let mut meta = SessionMeta {
            prompt_nonce: "n0nce".into(),
            ..SessionMeta::default()
        };
        let mut carry = Vec::new();
        // 30 lines through a 4-row screen: 27 scroll into an 8-line history
        for i in 0..30 {
            let line = format!("L{i}\r\n");
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, line.as_bytes());
        }
        assert_eq!(t.grid().history_size(), 8, "history is at its cap");
        assert_eq!(meta.evicted, 19, "27 scrolled - 8 kept = 19 evicted");
        // a new prompt mark lands exactly on the cursor row in grid space
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;A;n0nce\x07",
        );
        let m = meta.marks.last().unwrap();
        let grid_line = (m.abs - meta.evicted) as i64 - t.grid().history_size() as i64;
        assert_eq!(grid_line, t.grid().cursor.point.line.0 as i64);
        // the display offset was left untouched by the parking trick
        assert_eq!(t.grid().display_offset(), 0);
    }

    /// "Clear scrollback" from the window: the saved lines go, the screen
    /// stays, and a mark made before the clear still names its own row.
    #[test]
    fn clearing_the_scrollback_keeps_the_screen_and_the_marks() {
        use alacritty_terminal::index::{Line, Point};
        let size = TermSize { cols: 20, rows: 4 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        let mut meta = SessionMeta {
            prompt_nonce: "n0nce".into(),
            ..SessionMeta::default()
        };
        let mut carry = Vec::new();
        for i in 0..10 {
            let line = format!("L{i}\r\n");
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, line.as_bytes());
        }
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;A;n0nce\x07prompt",
        );
        let history = t.grid().history_size();
        assert!(history > 0, "the test needs saved lines");
        let screen = |t: &Term<VoidListener>| {
            t.bounds_to_string(
                Point::new(Line(0), Column(0)),
                Point::new(Line(3), Column(19)),
            )
        };
        let before = screen(&t);
        let cursor = t.grid().cursor.point;
        t.scroll_display(Scroll::Delta(3));

        feed_local(&mut p, &mut t, &mut meta, CLEAR_SCROLLBACK);

        assert_eq!(t.grid().history_size(), 0);
        assert_eq!(
            t.grid().display_offset(),
            0,
            "nothing left to be scrolled into"
        );
        assert_eq!(screen(&t), before, "the screen is untouched");
        assert_eq!(t.grid().cursor.point, cursor);
        assert_eq!(
            meta.evicted, history as u64,
            "the cleared lines count as evicted"
        );
        let m = meta.marks.last().unwrap();
        let grid_line = (m.abs - meta.evicted) as i64 - t.grid().history_size() as i64;
        assert_eq!(
            grid_line, cursor.line.0 as i64,
            "the prompt mark kept its row"
        );
    }

    /// "Reset terminal modes": what a crashed TUI leaves on goes off, and
    /// nothing ConPTY keeps its own copy of (text, colors, cursor) moves.
    #[test]
    fn the_mode_reset_turns_leftover_modes_off_and_leaves_the_screen() {
        use alacritty_terminal::index::{Line, Point};
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b[31mred text\x1b[?25l\x1b[?1003h\x1b[?1006h\x1b[?1004h\x1b[?1h\x1b=\x1b[?2004h\x1b[20h",
        );
        let left_on = TermMode::MOUSE_MOTION
            | TermMode::SGR_MOUSE
            | TermMode::FOCUS_IN_OUT
            | TermMode::APP_CURSOR
            | TermMode::APP_KEYPAD
            | TermMode::BRACKETED_PASTE
            | TermMode::LINE_FEED_NEW_LINE;
        assert!(t.mode().contains(left_on));
        assert!(!t.mode().contains(TermMode::SHOW_CURSOR));
        let cursor = t.grid().cursor.point;
        let fg = t.grid().cursor.template.fg;

        feed_local(&mut p, &mut t, &mut meta, MODE_RESET);

        assert!(!t.mode().intersects(left_on | TermMode::MOUSE_MODE));
        assert!(t.mode().contains(TermMode::SHOW_CURSOR));
        assert_eq!(t.grid().cursor.point, cursor, "the cursor did not move");
        assert_eq!(
            t.grid().cursor.template.fg,
            fg,
            "the color is ConPTY's to reset"
        );
        let row = t.bounds_to_string(
            Point::new(Line(0), Column(0)),
            Point::new(Line(0), Column(7)),
        );
        assert_eq!(row, "red text");
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
    }

    #[test]
    fn osc52_and_cwd_scan_with_split_payloads() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]52;c;aGVsbG8=");
        assert!(ev.clipboard.is_none(), "unterminated: carried");
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x07tail");
        assert_eq!(ev.clipboard.as_deref(), Some("hello"));

        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]9;9;\"C:\\Users\\Admin\\Bayan\\\"\x07",
        );
        assert_eq!(ev.cwd.as_deref(), Some(r"C:\Users\Admin\Bayan"));
        assert_eq!(meta.cwd.as_deref(), Some(r"C:\Users\Admin\Bayan"));
    }

    /// BAYAN-001: no BEL/ST means no clipboard write, a query is never a
    /// payload, and the decoded text is capped. Opt-in is a separate gate.
    #[test]
    fn osc52_requires_a_terminator_and_never_reads() {
        assert_eq!(scan_osc52(b"\x1b]52;c;aGVsbG8="), None, "unterminated");
        // the ESC of a following CSI is not a terminator either
        assert_eq!(scan_osc52(b"\x1b]52;c;aGVsbG8=\x1b[0m"), None);
        assert_eq!(
            scan_osc52(b"\x1b]52;c;aGVsbG8=\x07").as_deref(),
            Some("hello")
        );
        assert_eq!(
            scan_osc52(b"\x1b]52;c;aGVsbG8=\x1b\\").as_deref(),
            Some("hello")
        );
        // query forms. None of these may decode, and none is a reply.
        assert_eq!(scan_osc52(b"\x1b]52;c;?\x07"), None);
        assert_eq!(scan_osc52(b"\x1b]52;c;?\x1b\\"), None);
        assert_eq!(scan_osc52(b"\x1b]52;?\x07"), None);
        assert_eq!(scan_osc52(b"\x1b]52;c;\x07"), None, "empty write");
        // a later open sequence must not hide an earlier finished one
        assert_eq!(
            scan_osc52(b"\x1b]52;c;aGVsbG8=\x07\x1b]52;c;IQ==").as_deref(),
            Some("hello")
        );
        assert_eq!(
            scan_osc52(b"\x1b]52;c;aGVsbG8=\x07\x1b]52;c;IQ==\x07").as_deref(),
            Some("!")
        );
        // past the cap, even with a real BEL
        let mut big = b"\x1b]52;c;".to_vec();
        big.extend(
            base64::engine::general_purpose::STANDARD
                .encode(vec![b'A'; OSC52_MAX_BYTES + 1])
                .as_bytes(),
        );
        big.push(0x07);
        assert_eq!(scan_osc52(&big), None);
        let mut at_cap = b"\x1b]52;c;".to_vec();
        at_cap.extend(
            base64::engine::general_purpose::STANDARD
                .encode(vec![b'B'; OSC52_MAX_BYTES])
                .as_bytes(),
        );
        at_cap.push(0x07);
        assert_eq!(scan_osc52(&at_cap).map(|s| s.len()), Some(OSC52_MAX_BYTES));
        // longer than the carry window, still unterminated: not a write
        let mut carried = b"\x1b]52;c;".to_vec();
        carried.extend(std::iter::repeat_n(b'A', 5000));
        assert_eq!(scan_osc52(&carried), None);

        assert!(!allow_osc52_write(false, true, true), "default is off");
        assert!(!allow_osc52_write(false, false, true));
        assert!(
            !allow_osc52_write(true, false, true),
            "unfocused opt-in still does not write"
        );
        assert!(allow_osc52_write(true, true, true));
    }

    /// A background tab or an unfocused split must not set the clipboard,
    /// even when copy is enabled and the window itself is focused.
    #[test]
    fn osc52_write_only_from_the_focused_pane() {
        assert!(!allow_osc52_write(true, true, false));
        assert!(!allow_osc52_write(true, false, false));
        assert!(allow_osc52_write(true, true, true));
    }

    /// The 64 KiB constant is a decode backstop. One scan sees ~48 KiB, or
    /// ~51 KiB when the opener is still in the 4 KiB carry.
    #[test]
    fn osc52_visible_cap_is_the_scan_buffer() {
        assert_eq!(osc52_transport_room(PTY_READ), 49_146);
        assert_eq!(osc52_transport_room(PTY_READ + MAX_CARRY), 52_218);
        assert!(OSC52_MAX_BYTES > osc52_transport_room(PTY_READ + MAX_CARRY));
        assert_eq!(PTY_READ, 64 * 1024);
    }

    /// BAYAN-003: UNC and device paths are not directories we will probe.
    #[cfg(windows)]
    #[test]
    fn output_pause_toggles_and_kill_releases_the_reader() {
        let (mut session, _written) =
            Session::headless(TermSize { cols: 80, rows: 24 }, crate::test_proxy(), 991);
        assert!(!session.output_paused());
        assert!(session.toggle_output_paused());
        assert!(session.output_paused());
        assert!(!session.toggle_output_paused());
        session.set_output_paused(true);
        session.kill();
        assert!(
            !session.output_paused(),
            "a closing pane must let its reader thread finish"
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_last_output_is_read_as_lines_with_their_rows() {
        let size = TermSize { cols: 10, rows: 4 };
        let (mut session, _written) = Session::headless(size, crate::test_proxy(), 994);
        assert!(session.last_output(9).is_empty(), "no command yet");
        session.feed_local(b"$ x\r\none\r\nabcdefghi jkl\r\n\r\nlast\r\n\r\n$ ");
        {
            let mut meta = session.test_meta();
            let mark = |abs, out| CmdMark {
                abs,
                exit: None,
                out,
                cmd: "".into(),
            };
            meta.marks = [mark(0, Some(1)), mark(7, None)].into();
        }
        let row = |abs, text: &str| (abs, text.to_string());
        let lines = [
            row(1, "one"),
            row(2, "abcdefghi jkl"),
            row(4, ""),
            row(5, "last"),
        ];
        assert_eq!(session.last_output(9), lines);
        assert_eq!(session.last_output(2), lines[2..], "the newest are kept");
        let whole = session.last_output(3);
        assert_eq!(whole, lines[1..], "and none is cut where it wrapped");
        // a full-screen program covers the output
        session.feed_local(b"\x1b[?1049h");
        assert!(session.last_output(9).is_empty());
        assert!(!session.select_last_output());
        session.feed_local(b"\x1b[?1049l");
        assert_eq!(session.last_output(9), lines);
        // the rows moved, and the marks went with them
        session.resize(TermSize { cols: 20, rows: 4 });
        let wide = [
            row(1, "one"),
            row(2, "abcdefghi jkl"),
            row(3, ""),
            row(4, "last"),
        ];
        assert_eq!(session.last_output(9), wide);
        session.resize(TermSize { cols: 5, rows: 6 });
        let text = |lines: &[(u64, String)]| lines.iter().map(|l| l.1.clone()).collect::<Vec<_>>();
        assert_eq!(text(&session.last_output(9)), text(&lines));
        session.resize(TermSize { cols: 10, rows: 4 });
        assert_eq!(session.last_output(9), lines, "and back");
    }

    /// cmd reports no end of a command, but its next prompt is one.
    #[test]
    fn a_long_command_at_cmd_is_told_once() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let prompt = b"\x1b]133;A\x07C:\\>\x1b]133;B;cwd=C:\\\x07";
        let long = std::time::Instant::now().checked_sub(NOTIFY_AFTER);
        meta.unproven_started = Some(std::time::Instant::now());
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, prompt);
        assert_eq!(ev.finished, None, "a short one is not");
        meta.unproven_started = Some(long.expect("the machine is up that long"));
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, prompt);
        assert_eq!(ev.finished, Some(CmdOutcome::Unknown));
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, prompt);
        assert_eq!(ev.finished, None, "nor again without an Enter");
    }

    /// The prompt that follows `ssh` is the server's while ssh still runs.
    #[cfg(windows)]
    #[test]
    fn a_login_typed_at_cmd_has_no_end_to_tell() {
        for (typed, told) in [("ssh.exe me@host", false), ("ping host", true)] {
            let size = TermSize { cols: 40, rows: 5 };
            let (mut session, _written) = Session::headless(size, crate::test_proxy(), 995);
            session.feed_local(format!("C:\\>{typed}").as_bytes());
            session.test_meta().unproven_prompt = Some((0, 4));
            let t = session.term.lock();
            let mut meta = session.meta.lock_or_recover();
            capture_command_core(&t, &mut meta);
            assert_eq!(meta.unproven_cmd, typed);
            assert_eq!(meta.unproven_started.is_some(), told, "{typed}");
        }
    }

    /// A narrow pane wraps cmd's prompt, whose mark is at its end: none of
    /// the prompt is output, and its line starts where the text does.
    #[cfg(windows)]
    #[test]
    fn a_wrapped_prompt_is_not_part_of_the_output() {
        let size = TermSize { cols: 12, rows: 9 };
        let (mut session, _written) = Session::headless(size, crate::test_proxy(), 996);
        session.feed_local(b"C:\\long\\folder>echo hi");
        session.test_meta().unproven_prompt = Some((1, 3));
        {
            let t = session.term.lock();
            capture_command_core(&t, &mut session.meta.lock_or_recover());
        }
        session.feed_local(b"\r\nhi\r\n\r\nC:\\long\\folder>");
        session.test_meta().unproven_prompt = Some((5, 3));
        assert_eq!(session.test_meta().marks[0].abs, 0);
        let lines: Vec<_> = session.last_output(9).into_iter().map(|l| l.1).collect();
        assert_eq!(lines, ["hi"]);
    }

    /// The branch and the Tab at cmd's prompt read the line from the mark, so
    /// it has to be on the prompt after any new width.
    #[test]
    fn an_open_prompt_is_found_after_a_new_width() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let mut text = String::new();
        for i in 0..9 {
            text += &format!("{i} {}\r\n", "word ".repeat(i * 3));
        }
        text += "\x1b]133;A\x07C:\\repo>\x1b]133;B;cwd=C:\\repo\x07git sta";
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, text.as_bytes());
        let typed = |t: &Term<VoidListener>, m: &SessionMeta| {
            let (row, col) = m.unproven_prompt.unwrap();
            typed_command(t, m.evicted, Some(row), col)
        };
        for cols in [30, 12, 7, 90, 50] {
            let places = crate::row_places::Places::before(&mut meta, t.primary_grid(), true);
            t.resize(TermSize { cols, rows: 6 });
            places.after(&mut meta, t.primary_grid());
            assert_eq!(typed(&t, &meta).as_deref(), Some("git sta"), "{cols}");
        }
        assert!(meta.prompt_cwd.is_some());
        let row = crate::bidi_ctl::cursor_abs(&t, meta.evicted).0;
        assert!(
            meta.line_times.get(row).is_some(),
            "the last line has a time"
        );
    }

    /// The branch was drawn on the row where cmd's prompt had been before a
    /// split wrapped the lines above it.
    #[cfg(windows)]
    #[test]
    fn a_narrower_pane_finds_its_prompt_again() {
        let size = TermSize { cols: 40, rows: 8 };
        let (mut session, _written) = Session::headless(size, crate::test_proxy(), 994);
        let long = "a".repeat(35);
        session.feed_local(format!("{long}\r\n{long}\r\nC:\\>").as_bytes());
        session.test_meta().unproven_prompt = Some((2, 4));
        for (cols, rows, at) in [(20, 8, 4), (20, 3, 4), (40, 8, 2)] {
            session.resize(TermSize { cols, rows });
            assert_eq!(session.test_meta().unproven_prompt, Some((at, 4)));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_line_of_output_is_read_as_a_selection_copies_it() {
        let size = TermSize { cols: 10, rows: 6 };
        let (mut session, _written) = Session::headless(size, crate::test_proxy(), 995);
        let text = "$ x\r\n\u{645}\u{64f}\u{62d}\r\na\tb\r\nabcdefgh \u{4f60}\u{597d}\r\n$ ";
        session.feed_local(text.as_bytes());
        let mark = |abs, out| CmdMark {
            abs,
            exit: None,
            out,
            cmd: "".into(),
        };
        session.test_meta().marks = [mark(0, Some(1)), mark(5, None)].into();
        let lines: Vec<String> = session.last_output(9).into_iter().map(|l| l.1).collect();
        let expected = ["\u{645}\u{64f}\u{62d}", "a\tb", "abcdefgh \u{4f60}\u{597d}"];
        assert_eq!(lines, expected);
    }

    #[cfg(windows)]
    #[test]
    fn global_search_peek_reads_a_hit_without_scrolling() {
        let (mut session, _written) =
            Session::headless(TermSize { cols: 80, rows: 24 }, crate::test_proxy(), 992);
        session.feed_local(b"alpha\r\nbeta 123\r\n");
        let (_, preview) = session.search_peek("beta", false).unwrap();
        assert_eq!(preview, "beta 123");
        let (_, regex) = session.search_peek(r"b.ta\s+[0-9]+", true).unwrap();
        assert_eq!(regex, "beta 123");
        assert!(session.search_peek("missing", false).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn timestamped_history_export_marks_each_new_line() {
        let (session, _written) =
            Session::headless(TermSize { cols: 80, rows: 24 }, crate::test_proxy(), 993);
        let mut parser = Processor::new();
        let mut carry = Vec::new();
        {
            let mut term = session.test_term();
            let mut meta = session.test_meta();
            process_chunk(
                &mut parser,
                &mut term,
                &mut meta,
                &mut carry,
                b"alpha\r\nbeta\r\n",
            );
            assert!(meta.line_times.len() > 0);
        }
        let plain = session.history_text(false);
        assert!(plain.contains("alpha"));
        assert!(!plain.starts_with('['));
        let timed = session.history_text_with_times(false);
        let lines: Vec<&str> = timed.lines().collect();
        assert!(lines.iter().any(|line| line.contains("] alpha")));
        assert!(lines.iter().any(|line| line.contains("] beta")));
        assert!(lines.iter().any(|line| {
            line.strip_prefix('[')
                .and_then(|rest| rest.split(']').next())
                .is_some_and(|stamp| stamp.contains('.'))
        }));
    }

    #[test]
    fn prompt_arrow_keys_move_left_right_and_nowhere() {
        assert!(prompt_arrow_keys(4, 4).is_empty());
        assert_eq!(prompt_arrow_keys(4, 2), b"\x1b[D\x1b[D".to_vec());
        assert_eq!(prompt_arrow_keys(2, 5), b"\x1b[C\x1b[C\x1b[C".to_vec());
        assert_eq!(prompt_arrow_keys(0, 5000).len(), 4096 * 3);
    }

    #[cfg(windows)]
    #[test]
    fn prompt_click_targets_only_the_live_prompt_row() {
        let (mut session, _written) =
            Session::headless(TermSize { cols: 80, rows: 24 }, crate::test_proxy(), 995);
        session.feed_local(b"PS> ");
        assert!(
            session.prompt_click_target(0, 2).is_none(),
            "not at a prompt"
        );
        session.test_meta().at_prompt = true;
        assert_eq!(
            session.prompt_click_target(0, 2),
            Some(b"\x1b[D\x1b[D".to_vec())
        );
        assert_eq!(session.prompt_click_target(0, 4), Some(Vec::new()));
        assert!(session.prompt_click_target(1, 2).is_none());
    }

    #[test]
    fn the_frame_carries_the_running_commands_start_time() {
        let started = std::time::Instant::now();
        let mut meta = SessionMeta {
            cmd_started: Some(started),
            ..SessionMeta::default()
        };
        let mut frame = crate::pane_frame::PaneFrame::new();
        fill_meta(&mut meta, &mut frame, None);
        assert_eq!(frame.cmd_started, Some(started));
        meta.cmd_started = None;
        fill_meta(&mut meta, &mut frame, None);
        assert_eq!(frame.cmd_started, None);
    }

    #[test]
    fn local_cwd_rejects_unc_and_device_paths() {
        for bad in [
            r"\\evil.example\share\secret",
            r"\\evil.example\share",
            r"//evil.example/share",
            r"\\?\UNC\evil\share",
            r"\\?\unc\evil\share",
            r"\\.\UNC\evil\share",
            r"\\?\C:\Windows",
            r"\\.\C:\Windows",
            r"\\.\pipe\bayan",
            r"\\.\COM1",
            r"\??\UNC\evil\share",
            r"\??\C:\Windows",
            r"//?/UNC/evil/share",
            r"C:relative",
            "",
            "   ",
            "C:\\has\r\nline",
            r"C:\CON",
            r"C:\con.txt",
            r"C:\foo\NUL",
            r"C:\PRN.",
            r"C:\AUX ",
            r"C:\COM1",
            r"C:\foo\COM1.dat",
            r"C:\LPT9",
            r"C:\lpt1.txt",
            r"C:\foo:bar",
            r"C:\foo::$DATA",
            "C:\\a\u{202e}b",
            "C:\\a\u{200e}",
            "C:\\a\u{202b}b",
        ] {
            assert_eq!(accept_local_cwd(bad), None, "accepted {bad:?}");
        }
        assert_eq!(accept_local_cwd(r"C:\COM10").as_deref(), Some(r"C:\COM10"));
        assert_eq!(
            accept_local_cwd(r"C:\config").as_deref(),
            Some(r"C:\config")
        );
        assert_eq!(
            accept_local_cwd(r"C:\Users\Admin\Bayan\").as_deref(),
            Some(r"C:\Users\Admin\Bayan")
        );
        assert_eq!(
            accept_local_cwd("C:/Users/Admin").as_deref(),
            Some(r"C:\Users\Admin")
        );
        assert_eq!(accept_local_cwd(r"D:\").as_deref(), Some(r"D:\"));
        let long = format!(r"C:\{}", "a".repeat(5000));
        assert_eq!(accept_local_cwd(&long), None);

        let osc = |p: &str| {
            let mut v = b"\x1b]9;9;".to_vec();
            v.extend_from_slice(p.as_bytes());
            v.push(0x07);
            v
        };
        assert_eq!(scan_cwd(&osc(r"\\evil.example\share\secret")), None);
        assert_eq!(scan_cwd(&osc(r#""\\evil.example\share""#)), None);
        assert_eq!(scan_cwd(&osc(r"\\?\UNC\evil\share")), None);
        assert_eq!(
            scan_cwd(&osc(r"C:\Users\Admin\Bayan\")).as_deref(),
            Some(r"C:\Users\Admin\Bayan")
        );
        assert_eq!(scan_cwd(&osc(r"C:\CON")), None, "DOS device via 9;9");
        assert_eq!(scan_cwd(&osc(r"C:\foo::$DATA")), None, "ADS via 9;9");
        assert_eq!(scan_cwd(&osc("C:\\a\u{202e}b")), None, "bidi via 9;9");

        // a good report survives a later UNC one: nothing to probe, nothing to store
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &osc(r"C:\work"));
        assert_eq!(ev.cwd.as_deref(), Some(r"C:\work"));
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &osc(r"\\evil\share"));
        assert!(ev.cwd.is_none());
        assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));
    }

    /// OSC 7 and OSC 9;9 from a running command, or from the alt screen, do
    /// not replace the cwd. The prompt wrapper's report follows OSC 133 D
    /// in the same read and is still trusted.
    #[test]
    fn cwd_reports_only_at_the_prompt() {
        let osc9 = |p: &str| {
            let mut v = b"\x1b]9;9;".to_vec();
            v.extend_from_slice(p.as_bytes());
            v.push(0x07);
            v
        };
        let osc7 = |url: &str| {
            let mut v = b"\x1b]7;".to_vec();
            v.extend_from_slice(url.as_bytes());
            v.push(0x07);
            v
        };

        let (mut t, mut p, mut meta, mut carry) = test_term();
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &osc9(r"C:\work"));
        assert_eq!(ev.cwd.as_deref(), Some(r"C:\work"));

        meta.running_cmd = "cat".into();
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &osc9(r"C:\evil"));
        assert!(ev.cwd.is_none());
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            &osc7("file:///C:/evil"),
        );
        assert!(ev.cwd.is_none());
        assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));

        // Prompt order: D, A, 9;9, 7. The command was running at the first
        // byte. The report after D is the one that sticks, and 7 wins over 9;9.
        let mut prompt = b"\x1b]133;D;0;n0nce\x07\x1b]133;A;n0nce\x07".to_vec();
        prompt.extend(osc9(r"C:\from9"));
        prompt.extend(osc7("file:///C:/from7"));
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &prompt);
        assert_eq!(ev.cwd.as_deref(), Some(r"C:\from7"));
        assert_eq!(meta.cwd.as_deref(), Some(r"C:\from7"));
        assert!(meta.running_cmd.is_empty());

        // A report that sits before D in the same slice is not stored when
        // nothing trusted follows it.
        meta.running_cmd = "cat".into();
        let mut early = osc9(r"C:\early");
        early.extend_from_slice(b"\x1b]133;D;0\x07");
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &early);
        assert!(ev.cwd.is_none());
        assert_eq!(meta.cwd.as_deref(), Some(r"C:\from7"));

        // Alt screen rejects both reports. Leaving it in the same slice
        // trusts a report that comes after the leave.
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049h");
        assert!(t.mode().contains(TermMode::ALT_SCREEN));
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            &osc7("file:///C:/alt"),
        );
        assert!(ev.cwd.is_none());
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &osc9(r"C:\alt"));
        assert!(ev.cwd.is_none());
        assert!(meta.cwd.is_none());

        let mut leave = b"\x1b[?1049l".to_vec();
        leave.extend(osc7("file:///D:/after"));
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &leave);
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(ev.cwd.as_deref(), Some(r"D:\after"));
    }

    /// Comma, quote, a `\\` anywhere, an ADS colon, and `..` that escapes
    /// the drive are not a cwd and not an `explorer /select` argument.
    #[test]
    fn local_cwd_uses_the_link_forbidden_set() {
        // NEW-06: what a link refuses, a cwd refuses too
        for c in [
            '\u{200B}',
            '\u{2028}',
            '\u{FEFF}',
            '\u{E0041}',
            '\u{202E}',
            '\u{7}',
        ] {
            let p = format!(r"C:\work{c}dir");
            assert!(crate::link::is_forbidden(c));
            assert_eq!(accept_local_cwd(&p), None, "{c:?}");
        }
        assert_eq!(
            accept_local_cwd(r"C:\work\مشروع").as_deref(),
            Some(r"C:\work\مشروع")
        );
        // a Persian name spelled with ZWNJ is a real folder, not a spoof
        let fa = "C:\\work\\می\u{200C}خواهم";
        assert_eq!(accept_local_cwd(fa).as_deref(), Some(fa));
    }

    #[test]
    fn launcher_dir_goes_through_the_cwd_gate() {
        // NEW-03
        let yes = |_: &str| true;
        let win = r"C:\Windows";
        assert_eq!(
            launcher_dir_from(r"C:\Users\a\proj", win, Some(r"C:\Apps\Bayan"), yes).as_deref(),
            Some(r"C:\Users\a\proj")
        );
        // UNC, device and verbatim forms never get as far as the probe
        let never = |_: &str| -> bool { panic!("probed a refused path") };
        for bad in [
            r"\\server\share",
            r"\\?\C:\Users",
            r"\\.\pipe\x",
            r"\??\C:\x",
        ] {
            assert_eq!(launcher_dir_from(bad, win, None, never), None, "{bad}");
        }
        // the Windows directory, in any spelling
        assert_eq!(
            launcher_dir_from(r"c:\windows\system32", win, None, yes),
            None
        );
        assert!(is_under(r"\\?\C:\Windows\System32", win));
        // Bayan's own folder (Explorer's default cwd) falls through to home
        assert_eq!(
            launcher_dir_from(
                r"C:\Users\a\Downloads",
                win,
                Some(r"c:\users\a\downloads\"),
                yes
            ),
            None
        );
        // a remote drive / reparse point / missing dir: the probe says no
        assert_eq!(launcher_dir_from(r"Z:\x", win, None, |_| false), None);
    }

    #[test]
    fn prompt_nonce_never_falls_back_to_something_guessable() {
        // NEW-05
        assert_eq!(nonce_hex(None), NONCE_OFF);
        assert_eq!(nonce_hex(Some([0xab; 16])), "ab".repeat(16));
        // NONCE_OFF trusts nothing: no ;-split field can equal it, and it
        // is not the empty "trust everything" test nonce
        assert!(!NONCE_OFF.is_empty());
        for payload in [
            "A".to_string(),
            format!("A;{NONCE_OFF}"),
            "A;integration-off".into(),
            format!("D;0;{NONCE_OFF}"),
            format!("B{NONCE_OFF}"),
        ] {
            assert!(!osc133_trusted(payload.as_bytes(), NONCE_OFF), "{payload}");
        }
        assert!(osc133_trusted(b"A;n0nce", "n0nce"));
        assert!(osc133_trusted(b"B;n0nce", "n0nce"));
        // an empty nonce used to trust every mark. It trusts none.
        assert!(!osc133_trusted(b"A", ""));
        assert!(!osc133_trusted(b"B;x", ""));
        assert!(!osc133_trusted(b"D;0", ""));
        assert!(!osc133_trusted(b"A;n0nce", ""));
    }

    #[test]
    fn an_empty_nonce_does_not_authorize_a_directory_change() {
        let size = TermSize { cols: 40, rows: 4 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p = Processor::new();
        let mut meta = SessionMeta::default();
        assert!(meta.prompt_nonce.is_empty());
        meta.running_cmd = "cat".into();
        let mut carry = Vec::new();
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;D;0\x07\x1b]133;A\x07\x1b]7;file:///C:/evil\x07",
        );
        assert!(ev.cwd.is_none());
        assert_eq!(meta.running_cmd, "cat");
        assert!(meta.marks.is_empty());
    }

    /// ABIMISMATCH-001: `RtlGenRandom` returns a one-byte BOOLEAN. With the
    /// binding typed to match, a real call still yields a 32-hex nonce.
    #[test]
    fn prompt_nonce_comes_from_the_os_rng() {
        let a = fresh_prompt_nonce();
        assert_eq!(a.len(), 32, "{a}");
        assert!(a.bytes().all(|b| b.is_ascii_hexdigit()), "{a}");
        assert_ne!(a, fresh_prompt_nonce());
    }

    /// The window proxy's batching, over a test sink instead of winit: what
    /// gets past `absorb` is what the proxy would post right away.
    struct BatchListener(Arc<Mutex<EventBatch>>, Arc<Mutex<Vec<String>>>);

    impl EventListener for BatchListener {
        fn send_event(&self, event: Event) {
            if let Some(event) = self.0.lock_or_recover().absorb(event) {
                self.1.lock_or_recover().push(format!("{event:?}"));
            }
        }

        fn reply(&self, text: String) -> Option<String> {
            match self.0.lock_or_recover().absorb(Event::PtyWrite(text)) {
                Some(Event::PtyWrite(text)) => Some(text),
                _ => None,
            }
        }
    }

    type BatchTerm = (
        Term<BatchListener>,
        Arc<Mutex<EventBatch>>,
        Arc<Mutex<Vec<String>>>,
    );

    fn batch_term() -> BatchTerm {
        let batch = Arc::new(Mutex::new(EventBatch::default()));
        let posted = Arc::new(Mutex::new(Vec::new()));
        let size = TermSize { cols: 40, rows: 6 };
        let listener = BatchListener(Arc::clone(&batch), Arc::clone(&posted));
        (Term::new(Config::default(), &size, listener), batch, posted)
    }

    fn run_batched(
        t: &mut Term<BatchListener>,
        batch: &Mutex<EventBatch>,
        data: &[u8],
    ) -> ChunkOutput {
        let (mut p, mut meta, mut carry) = (Processor::new(), SessionMeta::default(), Vec::new());
        batch.lock_or_recover().begin();
        let ev = process_chunk(&mut p, t, &mut meta, &mut carry, data);
        batch
            .lock_or_recover()
            .finish(ev.clean_claude, ev.status_queries, ev.pty_replies)
    }

    /// Primary DA lists Sixel (parameter 4, not the VT420 level 64) only
    /// when the ConPTY host actually passes DCS through. A cursor report
    /// is not rewritten.
    #[test]
    fn da1_advertises_sixel_only_when_passthrough_is_active() {
        let off = da1_reply(false);
        let on = da1_reply(true);
        assert_eq!(off, "\u{1b}[?6c");
        assert!(!da1_advertises_sixel(off), "{off:?}");
        assert!(da1_advertises_sixel(on), "{on:?}");
        assert!(on.starts_with("\u{1b}[?64;"), "{on:?}");
        assert!(on.contains(";4c"), "{on:?}");
        // The level itself contains the digit 4. That is not the attribute.
        assert!(!da1_advertises_sixel("\u{1b}[?64c"));
        assert!(da1_advertises_sixel("\u{1b}[?64;1;4;6c"));
        assert_eq!(map_pty_reply("\u{1b}[?6c".into(), false), "\u{1b}[?6c");
        assert_eq!(map_pty_reply("\u{1b}[?6c".into(), true), on);
        assert_eq!(
            map_pty_reply("\u{1b}[1;1R".into(), true),
            "\u{1b}[1;1R",
            "a cursor report is not a DA"
        );
    }

    /// RESEXHAUST-001: one read of BEL bytes and terminal queries used to
    /// post one window event per byte or query, onto an unbounded queue.
    /// The reader now hands over at most one bell and one capped reply write.
    #[test]
    fn a_flood_of_bells_and_queries_is_one_bell_and_one_capped_write() {
        let (mut t, batch, posted) = batch_term();
        let one = run_batched(&mut t, &batch, b"\x1b[c");
        assert!(!one.bell);
        assert!(!one.replies.is_empty(), "alacritty answers DA");

        let mut flood = Vec::new();
        for _ in 0..20_000 {
            flood.extend_from_slice(b"\x07\x1b[c");
        }
        let out = run_batched(&mut t, &batch, &flood);
        assert!(out.bell);
        assert!(out.replies.len() <= MAX_CHUNK_REPLY_BYTES);
        assert!(out.replies.len() > MAX_CHUNK_REPLY_BYTES - one.replies.len());
        // whole replies only, never a cut one
        assert_eq!(out.replies.len() % one.replies.len(), 0);
        assert_eq!(out.replies.replace(&one.replies, ""), "");
        assert!(
            posted.lock_or_recover().is_empty(),
            "nothing bypassed the batch"
        );
    }

    /// A program sends the OSC 7501 query and then DA1, and reads the answers
    /// in order: DA1 on its own means the terminal has no program status.
    #[test]
    fn a_status_query_is_answered_before_the_device_attributes() {
        let (mut t, batch, _) = batch_term();
        let out = run_batched(&mut t, &batch, b"\x1b]7501;?\x1b\\\x1b[c");
        let rest = out.replies.strip_prefix(crate::status::QUERY_REPLY);
        assert!(rest.is_some_and(|r| r.ends_with('c')), "{:?}", out.replies);
    }

    /// The report reaches the window once, also when it was cut by a read.
    #[test]
    fn a_status_report_survives_a_split_read() {
        let (mut t, _, _) = batch_term();
        let (mut p, mut meta, mut carry) = (Processor::new(), SessionMeta::default(), Vec::new());
        let mut feed = |b: &[u8]| process_chunk(&mut p, &mut t, &mut meta, &mut carry, b).status;
        assert_eq!(feed(b"out\x1b]7501;state=blo"), None);
        let status = feed(b"cked:app=claude\x1b\\more").flatten().unwrap();
        assert_eq!(status.state, crate::status::State::Blocked);
        assert_eq!(status.text, "claude");
        assert_eq!(feed(b"plain text"), None);
        assert_eq!(feed(b"\x1b]133;A\x07$ "), Some(None), "the program is gone");
    }

    /// A program asks what it wants to know and then DA1, which every terminal
    /// answers: DA1 first means "not supported". Kitty's graphics and keyboard
    /// documents both say to ask this way.
    #[test]
    fn answers_come_back_in_the_order_of_the_questions() {
        for question in [
            "\x1b[?u",
            "\x1b[>q",
            "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\",
        ] {
            let (mut t, batch, _) = batch_term();
            let out = run_batched(&mut t, &batch, format!("{question}\x1b[c").as_bytes());
            assert!(out.replies.ends_with("\x1b[?6c"), "{:?}", out.replies);
            assert!(out.replies.len() > 5, "{question:?} was answered");
        }
    }

    /// A read that ends inside a letter used to swallow the next one when a
    /// third began before the fourth byte.
    #[test]
    fn a_read_that_ends_inside_a_letter_loses_nothing() {
        let text = "سلا ما é d ❤ 你a好";
        for cut in 0..=text.len() {
            let size = TermSize { cols: 40, rows: 6 };
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let (mut p, mut meta, mut carry) =
                (Processor::new(), SessionMeta::default(), Vec::new());
            let (first, second) = text.as_bytes().split_at(cut);
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, first);
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, second);
            let row = &t.grid()[alacritty_terminal::index::Line(0)];
            let seen: String = (0..text.chars().count() + 2)
                .map(|x| &row[Column(x)])
                .filter(|c| {
                    !c.flags
                        .contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER)
                })
                .map(|c| c.c)
                .collect();
            assert_eq!(seen, text, "cut at byte {cut}");
        }
    }

    #[test]
    fn bayans_own_replies_share_the_cap_and_keep_their_order() {
        let (mut t, batch, _) = batch_term();
        // kitty protocol off: `process_chunk` answers `CSI ? u` itself
        let mut flood = b"\x1b[c".to_vec();
        for _ in 0..20_000 {
            flood.extend_from_slice(b"\x1b[?u");
        }
        let out = run_batched(&mut t, &batch, &flood);
        assert!(out.replies.len() <= MAX_CHUNK_REPLY_BYTES);
        let kitty = out
            .replies
            .find("\x1b[?0u")
            .expect("a kitty reply got through");
        assert!(
            out.replies[..kitty].ends_with('c'),
            "alacritty's DA reply comes first"
        );

        // Claude mode's Ctrl+L rides in the same write, ahead of Bayan's replies
        batch.lock_or_recover().begin();
        let out = batch
            .lock_or_recover()
            .finish(true, 0, vec!["\x1b[?0u".into()]);
        assert_eq!(out.replies, "\x0c\x1b[?0u");
    }

    #[test]
    fn outside_a_read_events_pass_straight_through() {
        let mut batch = EventBatch::default();
        assert!(matches!(batch.absorb(Event::Bell), Some(Event::Bell)));
        assert!(matches!(
            batch.absorb(Event::PtyWrite("x".into())),
            Some(Event::PtyWrite(s)) if s == "x"
        ));
        batch.begin();
        assert!(batch.absorb(Event::Bell).is_none());
        assert!(matches!(batch.absorb(Event::Wakeup), Some(Event::Wakeup)));
        let out = batch.finish(false, 0, Vec::new());
        assert!(out.bell);
        // finish ends the read: the next bell is immediate again
        assert!(matches!(batch.absorb(Event::Bell), Some(Event::Bell)));
    }

    #[test]
    fn a_write_error_is_reported_once_until_the_window_shows_it() {
        let pending = std::sync::atomic::AtomicBool::new(false);
        assert!(first_report(&pending));
        assert!(!first_report(&pending));
        assert!(!first_report(&pending));
        pending.store(false, std::sync::atomic::Ordering::Release);
        assert!(first_report(&pending));
    }

    #[test]
    fn a_missing_exit_code_is_not_reported_as_success() {
        // BAYAN-013
        assert_eq!(CmdOutcome::from_exit(Some(0)), CmdOutcome::Ok);
        assert_eq!(CmdOutcome::from_exit(Some(2)), CmdOutcome::Failed);
        assert_eq!(CmdOutcome::from_exit(None), CmdOutcome::Unknown);
        assert_ne!(CmdOutcome::Unknown.title(), CmdOutcome::Ok.title());
    }

    #[test]
    fn a_poisoned_lock_is_recovered_not_fatal() {
        // BAYAN-015
        let m = Arc::new(Mutex::new(5));
        let m2 = Arc::clone(&m);
        let _ = std::thread::spawn(move || {
            let _g = m2.lock_or_recover();
            panic!("reader thread dies holding the lock");
        })
        .join();
        assert!(m.is_poisoned());
        assert_eq!(*m.lock_or_recover(), 5);
    }

    #[test]
    fn local_cwd_rejects_select_injection_and_ads() {
        for bad in [
            r"C:\x,/root,\\evil\share",
            r"C:\foo\\bar",
            "C:/foo//bar",
            "C:\\foo\"bar",
            r"C:\..\..\evil",
            r"C:\a.txt:evil.exe",
            r"C:\evil.exe::$DATA",
            r"C:\work\..\..\..\Windows",
        ] {
            assert_eq!(accept_local_cwd(bad), None, "accepted {bad:?}");
        }
        assert_eq!(accept_local_cwd(r"C:\a\..\b").as_deref(), Some(r"C:\b"));
        assert_eq!(accept_local_cwd(r"C:\a\.\b").as_deref(), Some(r"C:\a\b"));
        assert_eq!(accept_local_cwd(r"  C:\src  ").as_deref(), Some(r"C:\src"));
        assert_eq!(
            accept_local_cwd(r"C:\work\src\..\lib.rs").as_deref(),
            Some(r"C:\work\lib.rs")
        );
    }

    /// COM0/LPT0, superscript digits, the `$` devices, and a space before the
    /// extension. `COM10` stays a normal directory. A device component is
    /// rejected even when `..` would have popped it.
    #[test]
    fn local_cwd_rejects_spaced_superscript_and_dollar_devices() {
        let superscripts = [
            '\u{2070}', '\u{00B9}', '\u{00B2}', '\u{00B3}', '\u{2074}', '\u{2075}', '\u{2076}',
            '\u{2077}', '\u{2078}', '\u{2079}',
        ];
        for (i, digit) in superscripts.iter().enumerate() {
            let com = format!("C:\\COM{digit}");
            let lpt = format!("C:\\lpt{digit}.txt");
            assert_eq!(accept_local_cwd(&com), None, "COM superscript {i} in {com}");
            assert_eq!(accept_local_cwd(&lpt), None, "LPT superscript {i} in {lpt}");
        }
        for bad in [
            r"C:\COM0",
            r"C:\LPT0",
            r"C:\com0.txt",
            r"C:\CON .txt",
            r"C:\con .TXT",
            r"C:\CONIN$",
            r"C:\CONOUT$",
            r"C:\CLOCK$",
            r"C:\foo\CONIN$.txt",
            r"C:\CON\..\Users",
        ] {
            assert_eq!(accept_local_cwd(bad), None, "accepted {bad:?}");
        }
        assert_eq!(accept_local_cwd(r"C:\COM10").as_deref(), Some(r"C:\COM10"));
        assert_eq!(accept_local_cwd(r"C:\LPT10").as_deref(), Some(r"C:\LPT10"));
    }

    #[test]
    fn progress_reports_parse_every_state_and_the_last_one_wins() {
        assert_eq!(
            parse_progress(b"1;42"),
            Some(Some(Progress {
                state: ProgressState::Normal,
                percent: 42
            }))
        );
        assert_eq!(
            parse_progress(b"2;7"),
            Some(Some(Progress {
                state: ProgressState::Error,
                percent: 7
            }))
        );
        assert_eq!(
            parse_progress(b"3"),
            Some(Some(Progress {
                state: ProgressState::Indeterminate,
                percent: 0
            }))
        );
        assert_eq!(
            parse_progress(b"4;50"),
            Some(Some(Progress {
                state: ProgressState::Paused,
                percent: 50
            }))
        );
        assert_eq!(parse_progress(b"0"), Some(None), "state 0 clears");
        assert_eq!(
            parse_progress(b"1;250").unwrap().unwrap().percent,
            100,
            "clamped"
        );
        assert_eq!(parse_progress(b"9;1"), None, "unknown state ignored");
        assert_eq!(parse_progress(b"x"), None);
        // a burst collapses to its final value, through the real chunk path
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]9;4;1;10\x07work\x1b]9;4;1;90\x07",
        );
        assert_eq!(ev.progress.unwrap().unwrap().percent, 90);
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]9;4;0;0\x07");
        assert_eq!(ev.progress, Some(None));
        // the cwd report shares the OSC 9 prefix and must not be mistaken
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]9;9;C:\\x\x07");
        assert_eq!(ev.progress, None);
        assert_eq!(ev.notify, None);
    }

    /// A program killed mid-report never sends its own 9;4;0, so the bar
    /// would sit on the tab for the rest of the session. Coming back to a
    /// prompt means nothing is running, which is the same information.
    #[test]
    fn a_returning_prompt_clears_a_stale_progress_bar() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]9;4;1;40\x07");
        assert_eq!(ev.progress.unwrap().unwrap().percent, 40);
        // Ctrl+C: the shell prints a fresh prompt, the program said nothing
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;A;n0nce\x07PS> ",
        );
        assert_eq!(ev.progress, Some(None), "a returning prompt must clear it");
        // a finished command does the same
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;D;0;n0nce\x07",
        );
        assert_eq!(ev.progress, Some(None));
        // but a report in the SAME chunk is live, not stale: it wins
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;A;n0nce\x07\x1b]9;4;1;70\x07",
        );
        assert_eq!(ev.progress.unwrap().unwrap().percent, 70);
        // and an ordinary chunk still reports nothing either way
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"just output\r\n");
        assert_eq!(ev.progress, None);
    }

    #[test]
    fn notification_sequences_in_three_dialects() {
        // iTerm2 / ConEmu message form: no program title
        assert_eq!(
            scan_notify(b"\x1b]9;Build done\x07"),
            Some((String::new(), "Build done".into()))
        );
        // ConEmu subcommands are not messages
        assert_eq!(scan_notify(b"\x1b]9;4;1;50\x07"), None);
        assert_eq!(scan_notify(b"\x1b]9;9;C:\\Users\x07"), None);
        // rxvt-unicode form (Ghostty/WezTerm), ESC-backslash terminated
        assert_eq!(
            scan_notify(b"\x1b]777;notify;Claude;needs your approval\x1b\\"),
            Some(("Claude".into(), "needs your approval".into()))
        );
        // kitty form: title chunk and body chunk
        assert_eq!(
            scan_notify(b"\x1b]99;i=1:p=title;Tests\x07"),
            Some(("Tests".into(), String::new()))
        );
        assert_eq!(
            scan_notify(b"\x1b]99;i=1:d=1;all green\x07"),
            Some((String::new(), "all green".into()))
        );
        // several in one read: the LAST one is what the user sees
        assert_eq!(
            scan_notify(b"\x1b]9;first\x07 x \x1b]777;notify;T;second\x07"),
            Some(("T".into(), "second".into()))
        );
        assert_eq!(scan_notify(b"plain text"), None);
    }

    #[test]
    fn notification_requires_a_terminator() {
        // NEW-01: an unterminated request is not a notification, in any dialect
        assert_eq!(scan_notify(b"\x1b]9;Build done"), None);
        assert_eq!(scan_notify(b"\x1b]777;notify;T;body"), None);
        assert_eq!(scan_notify(b"\x1b]99;i=1:p=title;Tests"), None);
        // an ESC that is not ST does not terminate it either
        assert_eq!(scan_notify(b"\x1b]9;Build done\x1b[0m"), None);
        // a terminated request after an unterminated one still counts
        assert_eq!(
            scan_notify(b"\x1b]9;half \x1b]9;whole\x07"),
            Some((String::new(), "whole".into()))
        );
    }

    #[test]
    fn notification_text_is_sanitized_and_capped() {
        // controls, bidi overrides and zero-width characters are gone
        assert_eq!(
            scan_notify("\x1b]777;notify;Win\u{202E}dows\u{200B};a\tb\u{2028}c\x07".as_bytes()),
            Some(("Win dows".into(), "a b c".into()))
        );
        // long text is cut, with an ellipsis, at the caps
        let long = "x".repeat(1000);
        let seq = format!("\x1b]777;notify;{long};{long}\x07");
        let (t, b) = scan_notify(seq.as_bytes()).unwrap();
        assert_eq!(t.chars().count(), NOTIFY_TITLE_MAX);
        assert_eq!(b.chars().count(), NOTIFY_BODY_MAX);
        assert!(t.ends_with('…') && b.ends_with('…'));
        // R-06: invisible fillers and variation selectors are gone too
        assert_eq!(
            scan_notify("\x1b]9;a\u{3164}b\u{FE0F}c\u{E0100}d\x07".as_bytes()),
            Some((String::new(), "a b c d".into()))
        );
        // whitespace-only after cleaning: nothing to show
        assert_eq!(scan_notify("\x1b]9;\u{200B}\u{200B}\x07".as_bytes()), None);
    }

    #[test]
    fn posh_config_parses_common_profile_lines() {
        assert_eq!(
            parse_posh_config(
                r#"oh-my-posh init pwsh --config "C:\Users\Admin\.poshthemes\night-owl.omp.json" | Invoke-Expression"#
            ),
            Some(r"C:\Users\Admin\.poshthemes\night-owl.omp.json".to_string())
        );
        assert_eq!(
            parse_posh_config("oh-my-posh init powershell --config 'D:\\t\\x.omp.json' | iex"),
            Some(r"D:\t\x.omp.json".to_string())
        );
        assert_eq!(
            parse_posh_config("oh-my-posh init pwsh --config C:\\plain\\path.omp.json | iex"),
            Some(r"C:\plain\path.omp.json".to_string())
        );
        // commented-out lines and unrelated profiles yield nothing
        assert_eq!(
            parse_posh_config("# oh-my-posh init pwsh --config x.json\nSet-Alias g git"),
            None
        );
    }

    struct PtyLog(Arc<Mutex<Vec<String>>>);

    impl EventListener for PtyLog {
        fn send_event(&self, event: Event) {
            if let Event::PtyWrite(text) = event {
                self.0.lock_or_recover().push(text);
            }
        }
    }

    /// EventProxy's colour path with a fixed table instead of the global.
    struct ColorLog(Option<QueryColors>, Arc<Mutex<Vec<String>>>);

    impl EventListener for ColorLog {
        fn send_event(&self, event: Event) {
            if let Some(Event::PtyWrite(text)) = answer_color_query(event, self.0.as_ref()) {
                self.1.lock_or_recover().push(text);
            }
        }
    }

    fn color_replies(table: Option<QueryColors>, input: &[u8]) -> Vec<String> {
        let log = Arc::new(Mutex::new(Vec::new()));
        let size = TermSize { cols: 40, rows: 6 };
        let mut t = Term::new(Config::default(), &size, ColorLog(table, Arc::clone(&log)));
        let mut p: Processor = Processor::new();
        p.advance(&mut t, input);
        let out = log.lock_or_recover().clone();
        out
    }

    fn sample_colors() -> QueryColors {
        let mut c = [(0xaa, 0xbb, 0xcc); 259];
        c[1] = (0xcf, 0x22, 0x2e);
        c[256] = (0xe6, 0xed, 0xf3);
        c[257] = (0x0d, 0x11, 0x17);
        c
    }

    #[test]
    fn color_queries_are_answered_with_the_painted_colours() {
        let got = color_replies(
            Some(sample_colors()),
            b"\x1b]11;?\x07\x1b]10;?\x1b\\\x1b]4;1;?\x07\x1b]12;?\x07",
        );
        assert_eq!(
            got,
            [
                "\x1b]11;rgb:0d0d/1111/1717\x07",
                "\x1b]10;rgb:e6e6/eded/f3f3\x1b\\",
                "\x1b]4;1;rgb:cfcf/2222/2e2e\x07",
                "\x1b]12;rgb:aaaa/bbbb/cccc\x07",
            ]
        );
    }

    #[test]
    fn without_a_colour_table_a_query_gets_no_reply() {
        // before the first renderer: silence (programs time out), never a
        // made-up colour
        assert!(color_replies(None, b"\x1b]11;?\x07").is_empty());
        // a set is not a query
        assert!(color_replies(Some(sample_colors()), b"\x1b]11;#ffffff\x07").is_empty());
    }

    /// The reply is read when the query arrives, not when the listener was
    /// built. That is the theme switch: `set_query_colors` replaces the
    /// table, and the next OSC 11 hears the new background.
    #[test]
    fn a_theme_change_is_the_next_colour_reply() {
        let table = Arc::new(Mutex::new(sample_colors()));
        struct Live(Arc<Mutex<QueryColors>>, Arc<Mutex<Vec<String>>>);
        impl EventListener for Live {
            fn send_event(&self, event: Event) {
                let colors = *self.0.lock_or_recover();
                if let Some(Event::PtyWrite(text)) = answer_color_query(event, Some(&colors)) {
                    self.1.lock_or_recover().push(text);
                }
            }
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        let size = TermSize { cols: 40, rows: 6 };
        let mut t = Term::new(
            Config::default(),
            &size,
            Live(Arc::clone(&table), Arc::clone(&log)),
        );
        let mut p: Processor = Processor::new();
        p.advance(&mut t, b"\x1b]11;?\x07");
        assert_eq!(
            log.lock_or_recover().as_slice(),
            ["\x1b]11;rgb:0d0d/1111/1717\x07"]
        );
        let dracula = crate::render::theme_by_name("Dracula").unwrap();
        assert_ne!(dracula.bg, (0x0d, 0x11, 0x17));
        table.lock_or_recover()[257] = dracula.bg;
        p.advance(&mut t, b"\x1b]11;?\x07");
        let (r, g, b) = dracula.bg;
        assert_eq!(
            log.lock_or_recover().as_slice(),
            [
                "\x1b]11;rgb:0d0d/1111/1717\x07",
                format!("\x1b]11;rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x07").as_str(),
            ]
        );
    }

    /// What EventProxy posts for one event, without the winit proxy.
    struct HostProbe {
        pane: u64,
        writes: Arc<Mutex<Vec<String>>>,
        loads: Arc<Mutex<Vec<alacritty_terminal::term::ClipboardType>>>,
    }

    impl EventListener for HostProbe {
        fn send_event(&self, event: Event) {
            let Some(event) = prepare_event(self.pane, event) else {
                return;
            };
            match event {
                Event::PtyWrite(text) => self.writes.lock_or_recover().push(text),
                Event::ClipboardLoad(kind, _) => self.loads.lock_or_recover().push(kind),
                _ => {}
            }
        }
    }

    fn host_feed(
        pane: u64,
        config: Config,
        input: &[u8],
    ) -> (Vec<String>, Vec<alacritty_terminal::term::ClipboardType>) {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let loads = Arc::new(Mutex::new(Vec::new()));
        let size = TermSize { cols: 80, rows: 24 };
        let mut t = Term::new(
            config,
            &size,
            HostProbe {
                pane,
                writes: Arc::clone(&writes),
                loads: Arc::clone(&loads),
            },
        );
        let mut p: Processor = Processor::new();
        p.advance(&mut t, input);
        let writes = writes.lock_or_recover().clone();
        let loads = loads.lock_or_recover().clone();
        (writes, loads)
    }

    /// `CSI 14 t` is the text area in pixels, from the cell size and the
    /// pane's grid. No metrics yet means no reply.
    #[test]
    fn text_area_size_comes_from_the_cell_grid() {
        let pane = u64::MAX;
        clear_text_area_grid(pane);
        let (writes, _) = host_feed(pane, Config::default(), b"\x1b[14t");
        assert!(writes.is_empty(), "no cell size yet: {writes:?}");

        // 9.2px → 9, 18.6px → 19. 24×19 by 80×9.
        set_text_area_cell(9.2, 18.6);
        set_text_area_grid(pane, 80, 24);
        let (writes, _) = host_feed(pane, Config::default(), b"\x1b[14t");
        assert_eq!(writes, ["\x1b[4;456;720t"]);
        clear_text_area_grid(pane);
    }

    /// Default config writes nothing for an OSC 52 read. When the emulator
    /// does deliver `ClipboardLoad`, it is forwarded and still not answered
    /// — not even with an empty OSC 52. The read flag does not change that
    /// until the clipboard is actually read.
    #[test]
    fn osc52_query_writes_nothing_and_the_load_is_forwarded() {
        use alacritty_terminal::term::ClipboardType;
        assert!(!crate::config::UserConfig::default().osc52_read_enabled());

        let (writes, loads) = host_feed(1, Config::default(), b"\x1b]52;c;?\x07");
        assert!(
            writes.is_empty(),
            "default config must not PtyWrite an OSC 52 reply: {writes:?}"
        );
        assert!(loads.is_empty(), "OnlyCopy never emits the load");

        // The live pane asks alacritty to deliver the load (OnlyPaste) and
        // then refuses the reply.
        let cfg = Config {
            osc52: Osc52::OnlyPaste,
            ..Config::default()
        };
        let (writes, loads) = host_feed(1, cfg, b"\x1b]52;c;?\x07");
        assert!(writes.is_empty(), "{writes:?}");
        assert_eq!(loads, vec![ClipboardType::Clipboard]);
    }

    #[test]
    fn new_pty_advertises_a_standard_terminfo_entry_and_truecolor() {
        let mut cmd = CommandBuilder::new("ssh.exe");
        cmd.env("TERM", "unknown-parent-terminal");
        terminal_environment(&mut cmd);
        assert_eq!(
            cmd.get_env("TERM"),
            Some(std::ffi::OsStr::new("xterm-256color"))
        );
        assert_eq!(
            cmd.get_env("COLORTERM"),
            Some(std::ffi::OsStr::new("truecolor"))
        );
        assert_eq!(
            cmd.get_env("TERM_PROGRAM"),
            Some(std::ffi::OsStr::new("Bayan"))
        );
    }

    #[test]
    fn clipboard_read_needs_focused_explicit_permission_and_is_size_bounded() {
        for enabled in [false, true] {
            for window in [false, true] {
                for pane in [false, true] {
                    assert_eq!(
                        allow_osc52_read(enabled, window, pane),
                        enabled && window && pane
                    );
                }
            }
        }
        assert_eq!(
            approved_clipboard_reply("مرحبا"),
            Some("\x1b]52;c;2YXYsdit2KjYpw==\x07".into())
        );
        assert!(approved_clipboard_reply(&"x".repeat(OSC52_MAX_BYTES + 1)).is_none());
        assert!(approved_clipboard_reply(&"x".repeat(OSC52_MAX_BYTES)).is_some());
        assert_eq!(approved_clipboard_reply(""), Some("\x1b]52;c;\x07".into()));
    }

    #[test]
    fn clipboard_query_flood_is_rate_limited_even_across_batches() {
        use alacritty_terminal::term::ClipboardType;
        let query = || {
            Event::ClipboardLoad(
                ClipboardType::Clipboard,
                std::sync::Arc::new(|s| s.to_string()),
            )
        };
        let mut batch = EventBatch::default();
        assert!(batch.absorb(query()).is_some());
        batch.begin();
        for _ in 0..1000 {
            assert!(batch.absorb(query()).is_none());
        }
        batch.finish(false, 0, vec![]);
        assert!(batch.absorb(query()).is_none());
        batch.clipboard_read_after = Some(Instant::now());
        assert!(batch.absorb(query()).is_some());
    }

    struct KittyFixture {
        term: Term<PtyLog>,
        parser: Processor,
        meta: SessionMeta,
        carry: Vec<u8>,
        log: Arc<Mutex<Vec<String>>>,
    }

    fn kitty_term(protocol: bool) -> KittyFixture {
        let log = Arc::new(Mutex::new(Vec::new()));
        let size = TermSize { cols: 40, rows: 6 };
        // Off means the parser never touches its keyboard stack. The probe
        // reply is synthesized by process_chunk, not by alacritty.
        let config = Config {
            kitty_keyboard: protocol,
            ..Config::default()
        };
        KittyFixture {
            term: Term::new(config, &size, PtyLog(Arc::clone(&log))),
            parser: Processor::new(),
            meta: SessionMeta {
                kitty_protocol: protocol,
                prompt_nonce: "n0nce".into(),
                ..SessionMeta::default()
            },
            carry: Vec::new(),
            log,
        }
    }

    fn take_writes(log: &Mutex<Vec<String>>) -> Vec<String> {
        std::mem::take(&mut *log.lock_or_recover())
    }

    #[test]
    fn kitty_push_pop_set_and_query() {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(true);
        let kitty = TermMode::KITTY_KEYBOARD_PROTOCOL;

        // a probe before any push reports 0 and must not invent a stack level
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u");
        assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
        assert!(!t.mode().intersects(kitty));

        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u");
        assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
        let other_flags = kitty.difference(TermMode::DISAMBIGUATE_ESC_CODES);
        assert!(!t.mode().intersects(other_flags));

        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>31u\x1b[?u");
        assert_eq!(take_writes(&log), vec!["\x1b[?31u".to_string()]);
        assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
        assert!(t.mode().contains(TermMode::REPORT_ASSOCIATED_TEXT));

        // pop restores the pushed 1, not zero — and not a phantom from the probe
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[<u\x1b[?u");
        assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);

        // CSI = updates flags in place: union alternate (4) onto 1, then
        // clear disambiguate (bit 1) with mode 3. The query must report the
        // mode bits, which stock 0.26 would not — it answers from the stack.
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[=4;2u\x1b[?u");
        assert_eq!(take_writes(&log), vec!["\x1b[?5u".to_string()]);
        assert!(t.mode().contains(TermMode::REPORT_ALTERNATE_KEYS));
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[=1;3u\x1b[?u");
        assert_eq!(take_writes(&log), vec!["\x1b[?4u".to_string()]);
        assert!(!t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));

        // clearing the last bit with CSI = must answer 0, not the stale push
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[=0u\x1b[?u");
        assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
        assert!(!t.mode().intersects(kitty));

        // rebuild a primary level, then check the alternate screen's own stack
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>4u");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049h\x1b[?u");
        assert!(t.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
        assert!(!t.mode().intersects(kitty));
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b[>8u\x1b[?1049l\x1b[?u",
        );
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        assert!(t.mode().contains(TermMode::REPORT_ALTERNATE_KEYS));
        assert_eq!(take_writes(&log), vec!["\x1b[?4u".to_string()]);
    }

    #[test]
    fn kitty_protocol_off_ignores_push_and_answers_zero() {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(false);
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b[>31u\x1b[=1u\x1b[<u\x1b[?u",
        );
        // We answer. The parser's kitty_keyboard flag is false, so it does not.
        assert!(take_writes(&log).is_empty());
        assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
        assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
        // a second probe is still zero — nothing stuck from the dropped push
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u");
        assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
        assert!(take_writes(&log).is_empty());
    }

    /// XTVERSION is answered once, wherever the reads cut it; a cursor shape,
    /// which ends in the same letter, is not a question. Mode 2027 (clusters
    /// share cells) is on for good.
    #[test]
    fn a_program_is_told_which_terminal_this_is() {
        let name = format!("\x1bP>|Bayan {}\x1b\\", env!("CARGO_PKG_VERSION"));
        for (reads, answers) in [
            (&[&b"a\x1b[>qb"[..]][..], 1),
            (&[b"\x1b[>0q"], 1),
            (&[b"a\x1b[", b">", b"qb"], 1),
            (&[b"\x1b[2 q", b"\x1b[q\x1b[>1q"], 0),
        ] {
            let KittyFixture {
                term: mut t,
                parser: mut p,
                mut meta,
                mut carry,
                log,
            } = kitty_term(false);
            let mut replies = Vec::new();
            for read in reads {
                replies
                    .extend(process_chunk(&mut p, &mut t, &mut meta, &mut carry, read).pty_replies);
            }
            assert_eq!(replies, vec![name.clone(); answers], "{reads:?}");
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2027$p");
            assert_eq!(take_writes(&log), ["\x1b[?2027;3$y"]);
        }
    }

    /// The BiDi filter emits one `Bytes` item for the query and another for
    /// the text after the stripped BDSM. `merge_chunk` has to keep both
    /// replies, or the `CSI ?0u` answer never reaches the PTY.
    #[test]
    fn kitty_query_reply_survives_merged_chunks() {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(false);
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u\x1b[8lNEXT");
        assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
        assert!(take_writes(&log).is_empty());
        let row = &t.grid()[alacritty_terminal::index::Line(0)];
        assert_eq!(row[Column(0)].c, 'N');
        assert_eq!(row[Column(1)].c, 'E');
        assert_eq!(row[Column(2)].c, 'X');
        assert_eq!(row[Column(3)].c, 'T');

        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b[?u\x1b[8l\x1b[?u",
        );
        assert_eq!(
            ev.pty_replies,
            vec!["\x1b[?0u".to_string(), "\x1b[?0u".to_string()]
        );
    }

    /// A `133;D` that does not carry the session nonce must not authorize
    /// the OSC 7 after it. The real prompt (D and A, both with the nonce)
    /// still stores the directory. Idle OSC 7, the clink case, does too.
    #[test]
    fn spoofed_133_d_does_not_accept_osc7_without_the_nonce() {
        let osc7 = |url: &str| {
            let mut v = b"\x1b]7;".to_vec();
            v.extend_from_slice(url.as_bytes());
            v.push(0x07);
            v
        };
        let (mut t, mut p, mut meta, mut carry) = test_term();
        meta.prompt_nonce = "n0nce".into();
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            &osc7("file:///C:/work"),
        );
        assert_eq!(
            ev.cwd.as_deref(),
            Some(r"C:\work"),
            "idle OSC 7 needs no 133"
        );

        meta.running_cmd = "cat".into();
        meta.bidi_mut().mode = crate::bidi_ctl::BidiMode::Explicit;
        let mut spoof = b"\x1b]133;D;0\x07".to_vec();
        spoof.extend(osc7("file:///C:/evil"));
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &spoof);
        assert!(ev.cwd.is_none());
        assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));
        assert_eq!(
            meta.running_cmd, "cat",
            "a spoofed D must not clear the command"
        );
        assert_eq!(
            meta.bidi.mode,
            crate::bidi_ctl::BidiMode::Implicit,
            "bidi still resets on any D"
        );

        let mut both = b"\x1b]133;D;0\x07\x1b]133;A\x07".to_vec();
        both.extend(osc7("file:///C:/evil"));
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &both);
        assert!(ev.cwd.is_none());
        assert_eq!(meta.running_cmd, "cat");

        // D with the nonce ends the command but does not arm the report.
        let mut only_d = b"\x1b]133;D;0;n0nce\x07".to_vec();
        only_d.extend(osc7("file:///C:/afterd"));
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &only_d);
        assert!(ev.cwd.is_none());
        assert!(meta.running_cmd.is_empty());
        assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));

        meta.running_cmd = "cat".into();
        let mut prompt = b"\x1b]133;D;0;n0nce\x07\x1b]133;A;n0nce\x07".to_vec();
        prompt.extend(osc7("file:///C:/from7"));
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &prompt);
        assert_eq!(ev.cwd.as_deref(), Some(r"C:\from7"));
        assert!(meta.running_cmd.is_empty());
    }

    /// NEW-02: with a session nonce, only the wrapper's B (carrying it)
    /// arms "at prompt"; a bare `133;B` from output clears it instead.
    #[test]
    fn osc133_b_needs_the_session_nonce() {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        meta.prompt_nonce = "n0nce".into();
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"PS> \x1b]133;B\x07");
        assert!(!meta.at_prompt, "a bare B must not arm at_prompt");
        assert_eq!(meta.prompt_col, None, "nor move the prompt column");
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\r\nPS> \x1b]133;B;n0nce\x07",
        );
        assert!(meta.at_prompt);
        assert_eq!(meta.prompt_col, Some(4));
        // a nested program prints a spoofed B: back to "not at prompt"
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;B;other\x07",
        );
        assert!(!meta.at_prompt);
        // the wrapper really does send B with the nonce
        // R-08: the live wrapper reads the nonce from a variable set from
        // the environment, never a literal on the command line
        let live = shell_integration_ps(NONCE_PS_EXPR);
        assert_eq!(live.matches(NONCE_PS_EXPR).count(), 3);
        assert!(
            live.contains("]133;B;$($global:__BY_N)$([char]7)"),
            "{live}"
        );
        let cap = nonce_capture_ps();
        assert!(
            cap.starts_with("$global:__BY_N=$env:BAYAN_PROMPT_NONCE;"),
            "{cap}"
        );
        assert!(cap.contains("Remove-Item Env:BAYAN_PROMPT_NONCE"), "{cap}");
        let ps = shell_integration_ps("n0nce");
        assert!(ps.contains("]133;B;n0nce$([char]7)"), "{ps}");
        assert_eq!(ps.matches("n0nce").count(), 3, "D, A and B each carry it");
    }

    struct MarkState {
        exits: Vec<Option<i32>>,
        at_prompt: bool,
        screen: String,
    }

    fn mark_state(bytes: &[u8]) -> MarkState {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        meta.prompt_nonce = "n0nce".into();
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, bytes);
        let mut screen = String::new();
        for line in 0..t.screen_lines() {
            let row = &t.grid()[alacritty_terminal::index::Line(line as i32)];
            for col in 0..t.columns() {
                screen.push(row[Column(col)].c);
            }
            screen.push('\n');
        }
        MarkState {
            exits: meta.marks.iter().map(|m| m.exit).collect(),
            at_prompt: meta.at_prompt,
            screen,
        }
    }

    /// nu (Option B) emits native OSC 133/633 marks: ST-terminated, with
    /// property fields (`k=i;click_events=1`), and NO nonce. They must parse
    /// as untrusted — like cmd — recording no command blocks or exit codes and
    /// never arming at_prompt. The `P` property mark is inert. The OSC bytes
    /// are not rendered as cells.
    #[test]
    fn nu_native_marks_are_untrusted_like_cmd() {
        let native = b"\x1b]133;A;k=i;click_events=1\x1b\\nu> \x1b]133;B\x1b\\\
                       \x1b]133;C\x1b\\echo hi\r\n\x1b]133;D;0\x1b\\\x1b]133;P;k=r\x1b\\";
        let s = mark_state(native);
        assert!(
            s.exits.is_empty(),
            "untrusted A/D record no blocks: {:?}",
            s.exits
        );
        assert!(!s.at_prompt, "untrusted B must not arm at_prompt");
        assert!(
            !s.screen.contains("k=i"),
            "OSC must not render: {:?}",
            s.screen
        );
        // The same frame WITH the nonce is trusted (parity check): block + exit.
        let trusted = b"\x1b]133;A;n0nce\x1b\\nu> \x1b]133;B;n0nce\x1b\\\
                        \x1b]133;C;n0nce\x1b\\echo hi\r\n\x1b]133;D;0;n0nce\x1b\\";
        let s = mark_state(trusted);
        assert_eq!(s.exits, vec![Some(0)]);
        assert!(s.at_prompt);
    }

    /// Bash and zsh print the same D/A/B frame as PowerShell, plus a C when
    /// the command starts. C is not a prompt boundary, so the blocks and
    /// the exit code match. The OSC bytes are not cells, including when the
    /// prompt is Arabic.
    #[test]
    fn bash_and_zsh_marks_match_powershell_and_stay_off_the_screen() {
        let nonce = "n0nce";
        let prompt = "بيان $ ";
        let ps = format!(
            "\x1b]133;D;0;{nonce}\x07\x1b]133;A;{nonce}\x07{prompt}\x1b]133;B;{nonce}\x07out\r\n\x1b]133;D;4;{nonce}\x07\x1b]133;A;{nonce}\x07{prompt}\x1b]133;B;{nonce}\x07"
        );
        let mut bash = crate::shellint::trusted_prompt_frame(0, nonce, prompt);
        bash.extend(crate::shellint::command_started_mark(nonce));
        bash.extend(b"out\r\n");
        bash.extend(crate::shellint::trusted_prompt_frame(4, nonce, prompt));
        let ps_state = mark_state(ps.as_bytes());
        let bash_state = mark_state(&bash);
        assert_eq!(bash_state.exits, ps_state.exits);
        assert_eq!(bash_state.at_prompt, ps_state.at_prompt);
        assert_eq!(ps_state.exits, vec![Some(4), None]);
        assert!(ps_state.at_prompt);
        for screen in [&ps_state.screen, &bash_state.screen] {
            assert!(screen.contains("بيان"), "{screen:?}");
            assert!(!screen.contains("133"), "{screen:?}");
            assert!(!screen.contains('\u{1b}'), "{screen:?}");
        }
    }

    /// cmd emits A and B with ST, no D and no nonce, so they are exactly as
    /// untrusted as bytes any program in the pane could print: A resets the
    /// BiDi mode the last command left on, and nothing else. No block, no
    /// "at a prompt", the running command stays, and an OSC 7 after them
    /// is not accepted.
    #[test]
    fn cmd_marks_are_untrusted() {
        let mut bytes = crate::shellint::cmd_prompt_frame("> ");
        bytes.extend(b"dir\r\n");
        bytes.extend(crate::shellint::cmd_prompt_frame("> "));
        let state = mark_state(&bytes);
        assert!(!state.at_prompt);
        assert!(state.exits.is_empty(), "{:?}", state.exits);
        assert!(state.screen.contains('>'));
        assert!(!state.screen.contains("133"), "{:?}", state.screen);
        assert!(!state.screen.contains('\u{1b}'));

        let (mut t, mut p, mut meta, mut carry) = test_term();
        meta.prompt_nonce = "n0nce".into();
        meta.running_cmd = "evil".into();
        meta.bidi_mut().mode = crate::bidi_ctl::BidiMode::Explicit;
        let mut forged = crate::shellint::cmd_prompt_frame("> ");
        forged.extend(osc7_of("file:///C:/evil"));
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &forged);
        assert!(ev.cwd.is_none());
        assert_eq!(meta.running_cmd, "evil");
        assert!(!meta.at_prompt);
        assert_eq!(meta.bidi.mode, crate::bidi_ctl::BidiMode::Implicit);
    }

    #[test]
    fn the_powershell_wrapper_carries_marks_only_when_integration_is_on() {
        // The integration gate now lives inside shellint::prepare; the
        // wrapper's own contract is asserted as data, not by scanning spawn.
        assert!(!powershell_setup(false, true, None, false).contains("133;"));
        assert!(powershell_setup(false, true, None, true).contains("133;"));
    }

    fn osc7_of(url: &str) -> Vec<u8> {
        let mut v = b"\x1b]7;".to_vec();
        v.extend_from_slice(url.as_bytes());
        v.push(0x07);
        v
    }

    /// Prompt showing, nonce set, cwd already `C:\work` from an idle OSC 7.
    fn prompt_ready() -> (Term<VoidListener>, Processor, SessionMeta, Vec<u8>) {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"PS> \x1b]133;B;n0nce\x07",
        );
        assert!(meta.at_prompt);
        assert_eq!(meta.prompt_col, Some(4));
        meta.prompt_nonce = "n0nce".into();
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            &osc7_of("file:///C:/work"),
        );
        assert_eq!(ev.cwd.as_deref(), Some(r"C:\work"));
        (t, p, meta, carry)
    }

    /// Enter already happened and `running_cmd` is empty. OSC 7 from the
    /// command is refused until a trusted 133 A. A spoofed D does not clear
    /// `cmd_pending`.
    fn assert_pending_blocks_osc7(
        t: &mut Term<VoidListener>,
        p: &mut Processor,
        meta: &mut SessionMeta,
        carry: &mut Vec<u8>,
        expected_command: &str,
    ) {
        assert_eq!(
            meta.running_cmd, expected_command,
            "command capture must match this scenario"
        );
        assert!(
            meta.cmd_pending,
            "Enter at the prompt must arm the nonce gate"
        );
        let ev = process_chunk(p, t, meta, carry, &osc7_of("file:///C:/evil"));
        assert!(ev.cwd.is_none());
        assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));

        let mut spoof = b"\x1b]133;D;0\x07".to_vec();
        spoof.extend(osc7_of("file:///C:/spoof"));
        let ev = process_chunk(p, t, meta, carry, &spoof);
        assert!(ev.cwd.is_none());
        assert!(
            meta.cmd_pending,
            "a spoofed D must not clear the pending command"
        );
        assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));

        let mut prompt = b"\x1b]133;D;0;n0nce\x07\x1b]133;A;n0nce\x07".to_vec();
        prompt.extend(osc7_of("file:///C:/from7"));
        let ev = process_chunk(p, t, meta, carry, &prompt);
        assert_eq!(ev.cwd.as_deref(), Some(r"C:\from7"));
        assert!(!meta.cmd_pending);
        assert!(meta.running_cmd.is_empty());
    }

    /// Paste and Enter arrive together. The shell has not echoed the paste,
    /// so the cursor is still on the prompt column and `running_cmd` stays
    /// empty.
    #[test]
    fn paste_and_enter_in_one_chunk_still_requires_the_osc7_nonce() {
        let (mut t, mut p, mut meta, mut carry) = prompt_ready();
        assert_eq!(t.grid().cursor.point.column.0, meta.prompt_col.unwrap());
        capture_command_core(&t, &mut meta);
        assert_pending_blocks_osc7(&mut t, &mut p, &mut meta, &mut carry, "");
    }

    /// Home, then Enter. The cursor is at column 0, which is not past the
    /// prompt, so the typed line is not read.
    #[test]
    fn home_then_enter_still_requires_the_osc7_nonce() {
        let (mut t, mut p, mut meta, mut carry) = prompt_ready();
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[H");
        assert_eq!(t.grid().cursor.point.column.0, 0);
        capture_command_core(&t, &mut meta);
        assert_pending_blocks_osc7(&mut t, &mut p, &mut meta, &mut carry, "");
    }

    /// The command wrapped onto the next line. The cursor column is back
    /// near 0, so it is not past the prompt column on the row above.
    #[test]
    fn wrapped_command_still_requires_the_osc7_nonce() {
        let (mut t, mut p, mut meta, mut carry) = prompt_ready();
        let pcol = meta.prompt_col.unwrap();
        let n = t.grid().columns() - pcol + 1;
        let line = "x".repeat(n);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, line.as_bytes());
        assert!(
            t.grid().cursor.point.line.0 > 0,
            "the command should occupy the next row, cursor {:?}",
            t.grid().cursor.point
        );
        assert!(
            t.grid().cursor.point.column.0 <= pcol,
            "cursor {:?} should sit at or before the prompt column",
            t.grid().cursor.point
        );
        capture_command_core(&t, &mut meta);
        assert_pending_blocks_osc7(&mut t, &mut p, &mut meta, &mut carry, &line);
    }

    #[test]
    fn kitty_stack_cap_survives_five_thousand_pushes() {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(true);
        let mut burst = Vec::with_capacity(5000 * 6);
        for _ in 0..5000 {
            burst.extend_from_slice(b"\x1b[>1u");
        }
        // Past the cap, a different flag must not land — those pushes are
        // dropped, not applied, and must not panic the parser.
        burst.extend_from_slice(b"\x1b[>31u");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, &burst);
        assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
        assert!(!t.mode().contains(TermMode::REPORT_ALL_KEYS_AS_ESC));
        assert_eq!(meta.kitty_depth, 16);

        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?uHi");
        assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);
        {
            let row = &t.grid()[alacritty_terminal::index::Line(0)];
            assert_eq!(row[Column(0)].c, 'H');
            assert_eq!(row[Column(1)].c, 'i');
        }
        // still a terminal: a pop under the cap answers, and more text lands
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[<16u\x1b[?u!");
        assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
        assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
        let row = &t.grid()[alacritty_terminal::index::Line(0)];
        assert_eq!(row[Column(2)].c, '!');
    }

    #[test]
    fn kitty_set_survives_alt_screen_without_a_query() {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(true);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u\x1b[=4;2u");
        assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
        assert!(t.mode().contains(TermMode::REPORT_ALTERNATE_KEYS));
        // No query in between. Leaving the alt screen reloads the stack;
        // the set must already be on that stack or the flags revert to 1.
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049h");
        assert!(t.mode().contains(TermMode::ALT_SCREEN));
        assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049l\x1b[?u");
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
        assert!(t.mode().contains(TermMode::REPORT_ALTERNATE_KEYS));
        assert_eq!(take_writes(&log), vec!["\x1b[?5u".to_string()]);
    }

    #[test]
    fn osc133_prompt_resets_keyboard_mode() {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(true);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>31uHi");
        assert!(t.mode().contains(TermMode::REPORT_ASSOCIATED_TEXT));
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;A;n0nce\x07\x1b[?u",
        );
        assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
        assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
        assert_eq!(meta.kitty_depth, 0);
        let row = &t.grid()[alacritty_terminal::index::Line(0)];
        assert_eq!(row[Column(0)].c, 'H', "reset must not wipe the prompt line");
        assert_eq!(row[Column(1)].c, 'i');
        assert!(!meta.marks.is_empty(), "the prompt mark is still recorded");
    }

    fn cell(t: &Term<PtyLog>, col: usize) -> char {
        t.grid()[alacritty_terminal::index::Line(0)][Column(col)].c
    }

    fn repeat(seq: &[u8], n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(seq.len() * n);
        for _ in 0..n {
            out.extend_from_slice(seq);
        }
        out
    }

    /// Forms vte still accepts as `CSI > u` that `kitty_seq_at` does not:
    /// a C0 inside the parameter, a C0 before the intermediate, a `:`.
    #[test]
    fn kitty_bypass_pushes_do_not_panic_on_or_off() {
        let variants: &[&[u8]] = &[b"\x1b[>1\x00u", b"\x1b[\x0b>1u", b"\x1b[>1:1u"];
        for protocol in [false, true] {
            for seq in variants {
                let KittyFixture {
                    term: mut t,
                    parser: mut p,
                    mut meta,
                    mut carry,
                    log,
                } = kitty_term(protocol);
                process_chunk(&mut p, &mut t, &mut meta, &mut carry, &repeat(seq, 5000));
                // VT inside `ESC [ VT > 1 u` is a real linefeed, so the proof
                // that the terminal is still usable is the cursor cell, not row 0.
                let at = t.grid().cursor.point;
                process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"Z");
                assert_eq!(
                    t.grid()[at.line][at.column].c,
                    'Z',
                    "protocol={protocol} seq={seq:?}"
                );
                let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u");
                if protocol {
                    assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
                    assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);
                    assert!(ev.pty_replies.is_empty());
                } else {
                    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
                    assert!(take_writes(&log).is_empty(), "parser must stay silent");
                    assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
                    assert_eq!(meta.kitty_depth, 0);
                }
            }
        }
    }

    #[test]
    fn ris_zeroes_keyboard_depth_on_both_screens() {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(true);
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            &repeat(b"\x1b[>1u", 16),
        );
        assert_eq!(meta.kitty_depth, 16);
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b[?1049h\x1b[>4u",
        );
        assert!(t.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(meta.kitty_depth, 1);
        assert_eq!(meta.kitty_alt_depth, 16);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1bc");
        assert!(meta.saw_ris, "the focus-tracking flag is the RIS signal");
        assert_eq!(
            meta.kitty_depth, 0,
            "RIS clears the counter, not only the parser"
        );
        assert_eq!(meta.kitty_alt_depth, 0);
        assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
        // the cap is not stuck at 16: a push after RIS is accepted
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u\x1b[?uZ");
        assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);
        assert_eq!(meta.kitty_depth, 1);
        assert_eq!(cell(&t, 0), 'Z');
    }

    #[test]
    fn prompt_keeps_the_selection_and_only_resets_the_current_stack() {
        use alacritty_terminal::index::{Point, Side};
        use alacritty_terminal::selection::{Selection, SelectionType};
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log: _,
        } = kitty_term(true);
        let point = Point::new(alacritty_terminal::index::Line(0), Column(0));
        // Empty stack: a prompt must not feed anything, so DECSC survives.
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"Hi\x1b7\x1b[2;4H");
        let saved = t.grid().saved_cursor.point;
        t.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;A;n0nce\x07",
        );
        assert!(t.selection.is_some(), "empty stack is a no-op");
        assert_eq!(t.grid().saved_cursor.point, saved);
        assert_eq!(cell(&t, 0), 'H');

        // A real level still must not visit the other screen.
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u");
        assert_eq!(meta.kitty_depth, 1);
        t.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;A;n0nce\x07\x1b[?u",
        );
        assert!(
            t.selection.is_some(),
            "prompt reset must not clear the selection"
        );
        assert_eq!(
            t.grid().saved_cursor.point,
            saved,
            "DECSC must survive the prompt"
        );
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
        assert_eq!(meta.kitty_depth, 0);
        assert_eq!(cell(&t, 0), 'H');
        assert_eq!(cell(&t, 1), 'i');
    }

    #[test]
    fn alt_screen_reset_keeps_the_tui_and_the_other_stack() {
        use alacritty_terminal::index::{Point, Side};
        use alacritty_terminal::selection::{Selection, SelectionType};
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(true);
        // Primary keeps disambiguate. Alt has report-all and the word TUI.
        // Ctrl+Shift+K (and shell exit) call the same helper.
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b[>1u\x1b[?1049hTUI\x1b[>8u",
        );
        assert!(t.mode().contains(TermMode::ALT_SCREEN));
        assert!(t.mode().contains(TermMode::REPORT_ALL_KEYS_AS_ESC));
        assert_eq!(meta.kitty_alt_depth, 1, "primary level is parked");
        let point = Point::new(alacritty_terminal::index::Line(0), Column(0));
        t.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
        reset_keyboard_modes(&mut p, &mut t, &mut meta);
        assert!(
            t.mode().contains(TermMode::ALT_SCREEN),
            "reset must not leave the alt screen"
        );
        assert_eq!(cell(&t, 0), 'T');
        assert_eq!(cell(&t, 1), 'U');
        assert_eq!(cell(&t, 2), 'I');
        assert!(t.selection.is_some());
        assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
        assert_eq!(meta.kitty_depth, 0);
        assert_eq!(meta.kitty_alt_depth, 1, "only the current screen's stack");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u");
        assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049l\x1b[?u");
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
        assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);
    }

    #[test]
    fn reset_is_a_noop_when_the_protocol_is_off() {
        use alacritty_terminal::index::{Point, Side};
        use alacritty_terminal::selection::{Selection, SelectionType};
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(false);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"Hi\x1b7\x1b[2;4H");
        let saved = t.grid().saved_cursor.point;
        let cursor = t.grid().cursor.point;
        let point = Point::new(alacritty_terminal::index::Line(0), Column(0));
        t.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            &repeat(b"\x1b[>1\x00u", 5000),
        );
        reset_keyboard_modes(&mut p, &mut t, &mut meta);
        let ev = process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            b"\x1b]133;A;n0nce\x07\x1b[?u",
        );
        assert!(t.selection.is_some());
        assert_eq!(t.grid().saved_cursor.point, saved);
        assert_eq!(
            t.grid().cursor.point,
            cursor,
            "the prompt must not move the cursor"
        );
        assert_eq!(cell(&t, 0), 'H');
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
        assert!(take_writes(&log).is_empty());
        assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
    }

    #[test]
    fn reset_pops_zero_value_layers_by_depth() {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(true);
        // Two counted levels. The top mode is 0, so no kitty bits are set.
        // A flags check would skip the reset and a later pop would reveal 1.
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u\x1b[>0u");
        assert_eq!(meta.kitty_depth, 2);
        assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
        reset_keyboard_modes(&mut p, &mut t, &mut meta);
        assert_eq!(meta.kitty_depth, 0);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u");
        assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
        // The extra pop must not uncover the buried 1.
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[<u\x1b[?u");
        assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
        assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    }

    #[test]
    fn reset_ignores_flag_bits_when_the_counted_depth_is_zero() {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(true);
        // A `:` sub-parameter is not counted, so kitty_depth stays 0 while
        // the real stack is 20 deep and disambiguate is on. Popping from
        // the flag bits would drain it. The depth is what we pop.
        process_chunk(
            &mut p,
            &mut t,
            &mut meta,
            &mut carry,
            &repeat(b"\x1b[>1:1u", 20),
        );
        assert_eq!(meta.kitty_depth, 0);
        assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
        reset_keyboard_modes(&mut p, &mut t, &mut meta);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u!");
        assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);
        assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
        assert_eq!(cell(&t, 0), '!');
    }

    #[test]
    fn protocol_off_answers_a_query_with_a_c0_inside_the_csi() {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(false);
        // NUL does not end the CSI. vte would still execute the query.
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?\x00u");
        assert!(take_writes(&log).is_empty(), "parser must stay silent");
        assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
        // C0 before the intermediate is the same sequence.
        let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[\x00?u");
        assert!(take_writes(&log).is_empty());
        assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
    }

    #[test]
    fn exit_reset_returns_the_live_parser_to_ground() {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log: _,
        } = kitty_term(true);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u");
        assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
        // A read that ended on ESC [ leaves the session parser in CSI.
        // Shell exit feeds the pop through that parser. A fresh one would
        // leave this machine inside the CSI, and 'Z' would not be text.
        p.advance(&mut t, b"\x1b[");
        reset_keyboard_modes(&mut p, &mut t, &mut meta);
        assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
        p.advance(&mut t, b"Z");
        assert_eq!(cell(&t, 0), 'Z');
    }
}

/// Throughput and memory probes. `#[ignore]`d: they feed hundreds of MB and
/// mean something only in release. Run them with
/// `cargo test --release -- --ignored measure_ --nocapture --test-threads=1`.
/// They print `PROBE` lines and assert only what must hold on any machine.
#[cfg(test)]
mod measure_probes {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;

    fn corpus(kind: &str, bytes: usize) -> Vec<u8> {
        let line: String = match kind {
            "ascii" => format!("{}\r\n", "build: compiling crate v0.1.0 ".repeat(4)),
            "sgr" => (0..12)
                .map(|i| format!("\x1b[38;5;{}m word{i} \x1b[0m", 16 + i * 17))
                .chain(std::iter::once("\r\n".to_string()))
                .collect(),
            "arabic" => format!("{}\r\n", "مرحبا بالعالم هذا سطر عربي ".repeat(4)),
            // Source code: lines of very different lengths, most of them short.
            "code" => include_str!("esc.rs").replace('\n', "\r\n"),
            _ => unreachable!(),
        };
        line.as_bytes()
            .iter()
            .copied()
            .cycle()
            .take(bytes)
            .collect()
    }

    #[cfg(windows)]
    fn private_mb() -> f64 {
        use windows_sys::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: a plain C struct of integers; all zeroes is a valid value.
        let mut c: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
        // SAFETY: `c` is a live, writable PROCESS_MEMORY_COUNTERS_EX whose
        // size is passed, and the pseudo-handle of this process needs no close.
        let ok = unsafe {
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                (&mut c as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            )
        };
        assert_ne!(ok, 0, "GetProcessMemoryInfo failed");
        c.PrivateUsage as f64 / (1024.0 * 1024.0)
    }

    fn term(scrollback: usize) -> Term<VoidListener> {
        let config = Config {
            scrolling_history: scrollback,
            ..Config::default()
        };
        Term::new(
            config,
            &TermSize {
                cols: 120,
                rows: 40,
            },
            VoidListener,
        )
    }

    /// MB/s through `process_chunk` (Bayan's whole per-read path) and through
    /// the bare vte parser, in PTY_READ-sized reads.
    #[test]
    #[ignore]
    fn measure_reader_throughput() {
        const BYTES: usize = 64 * 1024 * 1024;
        for kind in ["ascii", "sgr", "arabic"] {
            let data = corpus(kind, BYTES);
            let mb = data.len() as f64 / (1024.0 * 1024.0);

            let mut t = term(10_000);
            let mut p: Processor = Processor::new();
            let started = Instant::now();
            for chunk in data.chunks(PTY_READ) {
                p.advance(&mut t, chunk);
            }
            let raw = mb / started.elapsed().as_secs_f64();

            let mut t = term(10_000);
            let (mut p, mut meta, mut carry) =
                (Processor::new(), SessionMeta::default(), Vec::new());
            let started = Instant::now();
            for chunk in data.chunks(PTY_READ) {
                let _ = process_chunk(&mut p, &mut t, &mut meta, &mut carry, chunk);
            }
            let full = mb / started.elapsed().as_secs_f64();
            eprintln!(
                "PROBE throughput {kind:6} {mb:.0} MB: process_chunk {full:7.1} MB/s, vte alone {raw:7.1} MB/s ({:.0}% of vte)",
                100.0 * full / raw
            );
            assert_eq!(t.grid().history_size(), 10_000, "{kind}: scrollback filled");
        }
    }

    /// Time of each pass `process_chunk` makes over a read, alone, so a slow
    /// one shows up by name. Same corpora and read size as the throughput probe.
    #[test]
    #[ignore]
    fn measure_reader_stages() {
        const BYTES: usize = 64 * 1024 * 1024;
        fn kitty_scan(bytes: &[u8]) -> usize {
            let (mut i, mut segments) = (0, 0);
            while i < bytes.len() {
                if let Some(seq) = kitty_seq_at(bytes, i) {
                    i = seq.end;
                    continue;
                }
                segments += 1;
                i = next_kitty_seq(bytes, i + 1);
            }
            segments
        }
        for kind in ["ascii", "sgr", "arabic"] {
            let data = corpus(kind, BYTES);
            let mb = data.len() as f64 / (1024.0 * 1024.0);
            let time = |name: &str, f: &mut dyn FnMut(&[u8])| {
                let started = Instant::now();
                for chunk in data.chunks(PTY_READ) {
                    f(chunk);
                }
                let secs = started.elapsed().as_secs_f64();
                eprintln!(
                    "PROBE stage {kind:6} {name:22} {:8.1} ms ({:7.0} MB/s)",
                    secs * 1000.0,
                    mb / secs
                );
            };
            let mut images = crate::images::ImageFilter::default();
            time("image filter", &mut |c| {
                std::hint::black_box(images.pull(c));
            });
            time("next_grid_op", &mut |c| {
                let mut pos = 0;
                while let Some((_, end, _)) = next_grid_op(&c[pos..]) {
                    pos += end;
                }
            });
            let mut filter = SessionMeta::default().esc_filter;
            time("bidi_ctl filter", &mut |c| {
                std::hint::black_box(filter.pull(c));
            });
            time("incomplete_tail_start", &mut |c| {
                std::hint::black_box(incomplete_tail_start(c));
            });
            time("contains_ris", &mut |c| {
                std::hint::black_box(contains_ris(c));
            });
            time("scan_osc52", &mut |c| {
                std::hint::black_box(scan_osc52(c));
            });
            time("trusted_cwd", &mut |c| {
                std::hint::black_box(trusted_cwd(c, false, false, "n0nce"));
            });
            time("scan_notify", &mut |c| {
                std::hint::black_box(scan_notify(c));
            });
            time("scan_progress", &mut |c| {
                std::hint::black_box(scan_progress(c));
            });
            time("find_osc133", &mut |c| {
                std::hint::black_box(find_osc133(c, "n0nce"));
            });
            time("contains_alt_screen_csi", &mut |c| {
                std::hint::black_box(contains_alt_screen_csi(c));
            });
            time("kitty scan", &mut |c| {
                std::hint::black_box(kitty_scan(c));
            });
            let mut t = term(10_000);
            let mut p: Processor = Processor::new();
            time("vte advance", &mut |c| p.advance(&mut t, c));
            let mut t = term(10_000);
            let (mut p, mut meta) = (Processor::new(), SessionMeta::default());
            let mut replies = Vec::new();
            time("feed_counted", &mut |c| {
                feed_counted(&mut p, &mut t, &mut meta, c, &mut replies);
            });
        }
    }

    /// Private bytes after filling the scrollback, and again after the same
    /// amount once more: a bounded grid stops growing once it is full.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn measure_scrollback_memory() {
        let data = corpus("ascii", 32 * 1024 * 1024); // ~260k lines of 122 bytes
        for scrollback in [10_000, 100_000] {
            let before = private_mb();
            let mut t = term(scrollback);
            let (mut p, mut meta, mut carry) =
                (Processor::new(), SessionMeta::default(), Vec::new());
            let mut feed = |t: &mut Term<VoidListener>| {
                for chunk in data.chunks(PTY_READ) {
                    let _ = process_chunk(&mut p, t, &mut meta, &mut carry, chunk);
                }
            };
            feed(&mut t);
            let full = private_mb() - before;
            feed(&mut t);
            let again = private_mb() - before;
            eprintln!(
                "PROBE scrollback {scrollback:6} lines x 120 cols: +{full:6.1} MB once full, +{again:6.1} MB after as much again (history {})",
                t.grid().history_size()
            );
            assert_eq!(t.grid().history_size(), scrollback);
            assert!(
                again < full * 1.1 + 8.0,
                "{scrollback}: memory kept growing after the scrollback was full ({full:.1} -> {again:.1} MB)"
            );
        }
        // What a quiet pane keeps once `pack.rs` has been over its history.
        // Source code is the common case; `sgr` changes colour every few letters.
        for (kind, mb, scrollback, most) in [
            ("code", 8, 10_000, 0.3),
            ("code", 8, 100_000, 0.3),
            ("arabic", 32, 100_000, 0.65),
            ("sgr", 64, 100_000, 0.65),
        ] {
            let data = corpus(kind, mb * 1024 * 1024);
            let before = private_mb();
            let mut t = term(scrollback);
            let mut p: Processor = Processor::new();
            p.advance(&mut t, &data);
            let full = private_mb() - before;
            let start = std::time::Instant::now();
            t.grid_mut().pack_history(usize::MAX);
            let took = start.elapsed();
            let packed = private_mb() - before;
            eprintln!(
                "PROBE packed {scrollback:6} lines x 120 cols of {kind}: +{full:6.1} MB once full, +{packed:6.1} MB packed in {took:.1?}"
            );
            assert_eq!(t.grid().history_size(), scrollback);
            assert!(
                packed < full * most,
                "{kind} {scrollback}: packing gave too little back ({full:.1} -> {packed:.1} MB)"
            );
        }
    }
}

#[cfg(test)]
mod cluster_tests {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::{Column, Line};
    use alacritty_terminal::term::cell::Flags;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Handler;

    /// Print `text` in a terminal `columns` wide: the cells with something in
    /// them, and the column the cursor ends at.
    fn print(text: &str, columns: usize) -> (Vec<String>, usize) {
        let mut term = Term::new(Config::default(), &TermSize::new(columns, 3), VoidListener);
        text.chars().for_each(|c| term.input(c));
        let row = &term.grid()[Line(0)];
        let cells = (0..columns)
            .map(|i| &row[Column(i)])
            .filter(|cell| !cell.flags.contains(Flags::WIDE_CHAR_SPACER) && cell.c != ' ')
            .map(|cell| {
                std::iter::once(cell.c).chain(cell.zerowidth().into_iter().flatten().copied())
            })
            .map(String::from_iter)
            .collect();
        (cells, term.grid().cursor.point.column.0)
    }

    /// `Handler::input_str` writes a run of text at once. `input`, one
    /// character at a time, is the reference: every cell, the cursor and the
    /// scrollback have to come out the same.
    #[test]
    fn a_run_of_text_leaves_the_grid_as_single_characters_do() {
        use alacritty_terminal::grid::Dimensions;
        use alacritty_terminal::vte::ansi::{CharsetIndex, Processor, StandardCharset};
        const PIECES: [&str; 19] = [
            "plain text ",
            "a",
            "مرحبا ",
            "بِسْمِ ",
            "日本",
            "é",
            "e\u{301}",
            "👩\u{200d}💻",
            "❤\u{fe0f}",
            "🇸🇦",
            "\u{200f}",
            "═╗",
            "0123456789012345678901234567890123456789",
            "ก็",
            "漢",
            "漢字한글中文字符한국어漢字中文",
            "한글\u{301}",
            "─│█▓",
            "🚀🚀👍\u{1f3fd}",
        ];
        const CONTROLS: [&str; 12] = [
            "\r\n",
            "\r",
            "\x08",
            "\t",
            "\x1b[31;1m",
            "\x1b[0m",
            "\x1b[4h",
            "\x1b[4l",
            "\x1b[?7l",
            "\x1b[?7h",
            "\x1b[2;7H",
            "\x1b]8;id=1;https://a.example\x1b\\",
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut pick = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for round in 0..300 {
            let size = crate::term::TermSize {
                cols: 2 + pick(30),
                rows: 2 + pick(6),
            };
            let new = || Term::new(Config::default(), &size, VoidListener);
            let (mut runs, mut singles) = (new(), new());
            let (mut p, mut q): (Processor, Processor) = (Processor::new(), Processor::new());
            for step in 0..60 {
                if pick(3) == 0 {
                    let control = CONTROLS[pick(CONTROLS.len())].as_bytes();
                    p.advance(&mut runs, control);
                    q.advance(&mut singles, control);
                } else if pick(20) == 0 {
                    let set = [
                        StandardCharset::Ascii,
                        StandardCharset::SpecialCharacterAndLineDrawing,
                    ][pick(2)];
                    runs.configure_charset(CharsetIndex::G0, set);
                    singles.configure_charset(CharsetIndex::G0, set);
                } else {
                    let text: String = (0..1 + pick(5))
                        .map(|_| PIECES[pick(PIECES.len())])
                        .collect();
                    runs.input_str(&text);
                    text.chars().for_each(|c| singles.input(c));
                }
                assert_eq!(
                    (
                        runs.grid().cursor.point,
                        runs.grid().cursor.input_needs_wrap
                    ),
                    (
                        singles.grid().cursor.point,
                        singles.grid().cursor.input_needs_wrap
                    ),
                    "round {round} step {step}"
                );
            }
            assert_eq!(runs.grid().history_size(), singles.grid().history_size());
            for line in -(runs.grid().history_size() as i32)..size.rows as i32 {
                for col in 0..size.cols {
                    let (line, col) = (alacritty_terminal::index::Line(line), Column(col));
                    assert_eq!(
                        runs.grid()[line][col],
                        singles.grid()[line][col],
                        "round {round} line {line} column {col}"
                    );
                }
            }
        }
    }

    /// Which characters go in a run is a list by hand. Every one of the first
    /// two planes has to come out as `input` leaves it.
    #[test]
    fn every_character_in_a_run_keeps_its_width_and_its_cell() {
        use alacritty_terminal::grid::Dimensions;
        let size = crate::term::TermSize { cols: 9, rows: 2 };
        let new = || Term::new(Config::default(), &size, VoidListener);
        let (mut runs, mut singles) = (new(), new());
        for c in (' '..='\u{1ffff}').filter(|c| !c.is_control()) {
            for t in [&mut runs, &mut singles] {
                t.goto(0, 0);
                t.clear_screen(alacritty_terminal::vte::ansi::ClearMode::All);
            }
            let text: String = ['a', c, c, 'b'].iter().collect();
            runs.input_str(&text);
            text.chars().for_each(|c| singles.input(c));
            assert_eq!(
                runs.grid().cursor.point,
                singles.grid().cursor.point,
                "{:x}",
                c as u32
            );
            for line in 0..size.rows as i32 {
                let line = alacritty_terminal::index::Line(line);
                for col in 0..runs.columns() {
                    let col = Column(col);
                    let (run, single) = (&runs.grid()[line][col], &singles.grid()[line][col]);
                    assert_eq!(run, single, "{:x}", c as u32);
                }
            }
        }
    }

    #[test]
    fn a_cluster_takes_the_columns_the_console_host_gives_it() {
        // measured in OpenConsole, by asking it where its cursor is
        for (text, columns) in [
            ("🚀", 2),
            ("👩‍💻", 2),
            ("👨‍👩‍👧‍👦", 2),
            ("🇸🇦", 2),
            ("🇸", 1),
            ("❤️", 2),
            ("❤", 1),
            ("⚠️", 2),
            ("👍🏽", 2),
            ("☝🏽", 2),
            ("1️⃣", 2),
            ("🏳️‍🌈", 2),
            ("नि", 2),
            ("क्षि", 2),
            ("กำ", 2),
        ] {
            assert_eq!(print(text, 20), (vec![text.to_owned()], columns), "{text}");
        }
        assert_eq!(print("🇸🇦🇪", 20).1, 3);
        assert_eq!(print("👩\u{200d}a", 20).1, 3);
        assert_eq!(print("a\u{200d}b", 20).1, 2);
    }

    #[test]
    fn letters_that_stand_alone_keep_their_cells() {
        assert_eq!(
            print("مرحبا", 20),
            (["م", "ر", "ح", "ب", "ا"].map(String::from).into(), 5)
        );
        assert_eq!(print("سَلا", 20).1, 3);
        assert_eq!(print("你好한", 20).1, 6);
        assert_eq!(print("┌─█", 20).1, 3);
    }

    #[test]
    fn widening_writes_over_what_was_there() {
        let mut term = Term::new(Config::default(), &TermSize::new(6, 3), VoidListener);
        "abcdef".chars().for_each(|c| term.input(c));
        term.goto(0, 0);
        "❤️".chars().for_each(|c| term.input(c));
        let row = &term.grid()[Line(0)];
        assert!(row[Column(0)].flags.contains(Flags::WIDE_CHAR));
        assert!(row[Column(1)].flags.contains(Flags::WIDE_CHAR_SPACER));
        assert_eq!(
            (row[Column(2)].c, term.grid().cursor.point.column.0),
            ('c', 2)
        );
        // over the first half of a wide character, whose second half goes too
        term.goto(0, 0);
        "a你".chars().for_each(|c| term.input(c));
        term.goto(0, 0);
        "❤️".chars().for_each(|c| term.input(c));
        let row = &term.grid()[Line(0)];
        assert!(!row[Column(2)].flags.contains(Flags::WIDE_CHAR_SPACER));
    }

    #[test]
    fn the_last_column_has_no_room_to_widen() {
        let (cells, _) = print("abc❤️", 4);
        assert_eq!(cells, ["a", "b", "c", "❤️"]);
        assert_eq!(
            print("ab❤️", 4),
            (["a", "b", "❤️"].map(String::from).into(), 3)
        );
    }
}
