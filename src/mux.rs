//! Per-user session multiplexer.
//!
//! `bayan --mux-server` owns ConPTY sessions. The window talks to it over
//! a named pipe whose DACL allows only the current user's SID and whose
//! mode sets `PIPE_REJECT_REMOTE_CLIENTS`. Detach leaves the session in
//! the server; reattach replays the output tail; kill ends it. The server
//! process exits when nothing is left alive. `mux.enabled` defaults to
//! false, and while it is false the window does not start or dial a server.
//!
//! Both ends of the pipe are opened for overlapped I/O. Each end has one
//! thread parked in a read while another writes, and on a synchronous
//! handle Windows serializes the two: the write would wait for the read.
//! The server also queues frames per window and writes them on that
//! window's own thread, so one window that stops reading cannot hold up
//! the others. Past [`CLIENT_QUEUE`] frames the window is cut off and its
//! sessions are left detached.
//!
//! What this is not: a ConPTY created inside the window cannot be handed
//! across with `DuplicateHandle` yet. Sessions that can be detached are
//! the ones the server spawned (SSH, when the mux is on). A bounded disk
//! ring (`load_saved`) restores a dead session's recent output; full grid
//! persistence for in-window shells is still a separate item.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

/// Output kept per session and replayed on reattach. A longer history is
/// the file-restore work, not this pipe.
pub const TAIL_MAX: usize = 256 * 1024;
/// Bounded disk history per session (`<id>.log`), longer than the RAM tail so
/// a restore replays more scrollback. The ring rotates once it exceeds this by
/// `ROTATE_SLACK`; the cut is sanitised by `replay_bytes` on restore.
pub const DISK_HISTORY_MAX: usize = 4 * 1024 * 1024;
const ROTATE_SLACK: usize = 256 * 1024;
/// Bounded queue to the disk-history writer. Full → drop (best-effort longer
/// history; the RAM tail still guarantees `TAIL_MAX`). Never blocks the pipe.
const HISTORY_QUEUE: usize = 256;
/// Room for the longest frame, a saved session's whole output.
const MAX_FRAME: usize = 2 * DISK_HISTORY_MAX;
/// What one input frame carries, so a long paste is many of them.
const INPUT_FRAME: usize = 64 * 1024;
const MAX_SESSIONS: usize = 32;
/// Frames the server holds for one window before it gives up on it. PTY
/// output arrives in chunks of at most 8 KiB, so this is about 8 MiB.
pub const CLIENT_QUEUE: usize = 1024;
const PROTO_VERSION: u8 = 1;

/// `dwPipeMode` bit: refuse clients that are not on this machine.
/// Win32 `PIPE_REJECT_REMOTE_CLIENTS`.
pub const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
/// Win32 `FILE_FLAG_OVERLAPPED`. Without it a pending read on one thread
/// blocks a write on another, and both ends of this pipe do exactly that.
pub const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;

pub fn label_detach() -> &'static str {
    crate::lang::tr("فصل الجلسة", "Detach session")
}

pub fn label_reattach() -> &'static str {
    crate::lang::tr("إعادة الاتصال", "Reconnect")
}

pub fn label_kill() -> &'static str {
    crate::lang::tr("إنهاء الجلسة", "End session")
}

/// Palette rows for the mux. Detach and reattach are absent unless the
/// user opted in, so a default config cannot ask the window to start a server.
#[cfg(test)]
pub fn palette_labels(enabled: bool) -> Vec<&'static str> {
    let mut labels = vec![crate::ssh::label_open()];
    if enabled {
        labels.push(label_detach());
        labels.push(label_reattach());
    }
    labels
}

/// What to do with the server process. `None` does not connect and does not spawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    None,
    Connect,
    Spawn,
}

pub fn server_launch(enabled: bool, pipe_up: bool) -> Launch {
    if !enabled {
        Launch::None
    } else if pipe_up {
        Launch::Connect
    } else {
        Launch::Spawn
    }
}

/// The decision `ensure_mux` makes. When `enabled` is false the `connect`
/// and `spawn` hooks are not called — a disabled mux must not probe the
/// pipe and must not start `bayan --mux-server`.
#[cfg(test)]
pub fn connect_if_enabled(
    enabled: bool,
    mut connect: impl FnMut() -> bool,
    mut spawn: impl FnMut(),
) -> bool {
    match server_launch(enabled, false) {
        Launch::None => false,
        Launch::Connect | Launch::Spawn => {
            if connect() {
                return true;
            }
            spawn();
            connect()
        }
    }
}

/// One detached or attached session, as the protocol carries it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionSnap {
    pub id: u64,
    pub title: String,
    pub command: String,
    pub cols: u16,
    pub rows: u16,
    pub screen: Vec<u8>,
    /// A disk-only session whose live shell is gone: restore replays its
    /// saved output read-only (EOF after the tail), not a live pipe. Old
    /// snapshots predating this field load as `false`.
    #[serde(default)]
    pub dead: bool,
}

/// What the window asks the server to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    pub title: String,
    pub cwd: String,
    pub program: String,
    pub args: Vec<String>,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Spawn { token: u64, spec: SpawnSpec },
    Spawned { token: u64, id: u64 },
    Fail { token: u64, message: String },
    Detach { id: u64 },
    Detached { id: u64 },
    List,
    Sessions { sessions: Vec<SessionSnap> },
    Reattach { id: u64 },
    Reattached { snap: SessionSnap },
    Missing { id: u64 },
    Kill { id: u64 },
    Killed { id: u64 },
    Input { id: u64, bytes: Vec<u8> },
    Output { id: u64, bytes: Vec<u8> },
    Exit { id: u64, code: u32 },
    Resize { id: u64, cols: u16, rows: u16 },
    Error { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Start {
        id: u64,
        spec: SpawnSpec,
    },
    Stop {
        id: u64,
    },
    Write {
        id: u64,
        bytes: Vec<u8>,
    },
    Resize {
        id: u64,
        cols: u16,
        rows: u16,
    },
    /// Write the session's metadata + output tail to disk so a later
    /// reconnect can replay history even if the live slot is gone.
    Persist {
        snap: SessionSnap,
    },
    /// Delete a session's disk snapshot (on kill). A no-op when nothing was
    /// saved. Only names `<id>.json`/`<id>.log` under `saved_dir()`.
    Forget {
        id: u64,
    },
}

/// Disk-backed session tails (Phase A3). Bounded by [`TAIL_MAX`]; the live
/// pipe remains the source of truth while the server is up.
pub fn saved_dir() -> std::path::PathBuf {
    crate::config::bayan_dir().join("mux")
}

pub fn save_to(dir: &std::path::Path, snap: &SessionSnap) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_vec(snap).map_err(std::io::Error::other)?;
    std::fs::write(dir.join(format!("{}.json", snap.id)), json)
}

/// Read one saved snapshot. The server loads these into its dead registry at
/// startup (`MuxHub::load_saved_from`) so a reconnect can restore history.
pub fn load_from(dir: &std::path::Path, id: u64) -> Option<SessionSnap> {
    let bytes = std::fs::read(dir.join(format!("{id}.json"))).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save_saved(snap: &SessionSnap) {
    let _ = save_to(&saved_dir(), snap);
}

/// Delete a session's disk files (kill cleanup). Only `<id>.json`/`<id>.log`
/// under `dir`; the id is a u64, so there is no path to traverse.
pub fn forget_from(dir: &std::path::Path, id: u64) {
    let _ = std::fs::remove_file(dir.join(format!("{id}.json")));
    let _ = std::fs::remove_file(dir.join(format!("{id}.log")));
}

/// Delete the output of sessions that can never be offered again: a log with no
/// snapshot beside it, left by a server that ended with the session on screen.
/// A new session could also take the number and go on writing into it.
pub fn forget_orphans(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<u64>().ok());
        let log = path.extension().is_some_and(|e| e == "log");
        if let Some(id) = id.filter(|id| log && !dir.join(format!("{id}.json")).exists()) {
            forget_from(dir, id);
        }
    }
}

/// The last `max` bytes of a session's disk history ring, if any. The start
/// may fall mid-character/mid-escape; `replay_bytes` sanitises it on restore.
pub fn read_history_tail(dir: &std::path::Path, id: u64, max: usize) -> Option<Vec<u8>> {
    let bytes = std::fs::read(dir.join(format!("{id}.log"))).ok()?;
    if bytes.len() > max {
        Some(bytes[bytes.len() - max..].to_vec())
    } else {
        Some(bytes)
    }
}

/// Append a chunk to the ring and rotate it back to the last `max` bytes once
/// it grows past `max + slack`. Runs on the history writer thread, never on
/// the pipe path.
fn append_history(dir: &std::path::Path, id: u64, bytes: &[u8], max: usize, slack: usize) {
    use std::io::Write;
    let path = dir.join(format!("{id}.log"));
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    if f.write_all(bytes).is_err() {
        return;
    }
    drop(f);
    let Ok(meta) = std::fs::metadata(&path) else {
        return;
    };
    if meta.len() as usize <= max + slack {
        return;
    }
    if let Some(tail) = read_history_tail(dir, id, max) {
        let _ = std::fs::write(&path, tail);
    }
}

/// The disk-history writer: drains the bounded queue, appending each chunk to
/// its session ring. A full queue drops chunks (best-effort), so the pipe is
/// never backpressured by disk I/O.
///
/// `None` in place of a chunk ends the session's history: the files go. It
/// comes through the same queue, so no chunk still waiting brings them back.
fn history_writer(rx: mpsc::Receiver<(u64, Option<Vec<u8>>)>) {
    let dir = saved_dir();
    let _ = std::fs::create_dir_all(&dir);
    while let Ok((id, bytes)) = rx.recv() {
        match bytes {
            Some(bytes) => append_history(&dir, id, &bytes, DISK_HISTORY_MAX, ROTATE_SLACK),
            None => forget_from(&dir, id),
        }
    }
}

#[derive(Debug)]
struct Slot {
    title: String,
    command: String,
    cols: u16,
    rows: u16,
    screen: Vec<u8>,
    /// `Some` is the window that currently has this session on screen.
    /// `None` means detached: any of this user's windows may reattach it.
    attached_to: Option<u64>,
}

/// In-memory sessions. The pipe server and the in-process fake both drive this.
#[derive(Debug)]
pub struct MuxHub {
    next: u64,
    slots: BTreeMap<u64, Slot>,
    /// Disk-only sessions whose live shell is gone (server restarted). Loaded
    /// at startup; restore replays their saved output read-only. Their ids are
    /// reserved so a new live session never reuses one.
    saved: BTreeMap<u64, SessionSnap>,
}

impl MuxHub {
    pub fn new() -> Self {
        Self {
            next: 0,
            slots: BTreeMap::new(),
            saved: BTreeMap::new(),
        }
    }

    /// Load disk snapshots saved by a previous server into the dead registry,
    /// reserving their ids. Called once at server startup.
    pub fn load_saved(&mut self) {
        self.load_saved_from(&saved_dir());
    }

    pub fn load_saved_from(&mut self, dir: &std::path::Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue;
            };
            let Some(mut snap) = load_from(dir, id) else {
                continue;
            };
            snap.dead = true;
            // The disk ring holds a longer history than the JSON tail (it kept
            // growing after detach); replay it when present.
            if let Some(hist) = read_history_tail(dir, id, DISK_HISTORY_MAX) {
                if !hist.is_empty() {
                    snap.screen = replay_bytes(&hist);
                }
            }
            // spawn assigns `next += 1`; keep next at the max saved id so the
            // next live session lands above every restored one.
            self.next = self.next.max(id);
            self.saved.insert(id, snap);
        }
    }

    pub fn alive(&self) -> usize {
        self.slots.len()
    }

    fn snap_of(id: u64, slot: &Slot) -> SessionSnap {
        SessionSnap {
            id,
            title: slot.title.clone(),
            command: slot.command.clone(),
            cols: slot.cols,
            rows: slot.rows,
            screen: replay_bytes(&slot.screen),
            dead: false,
        }
    }

    fn spawn(&mut self, spec: &SpawnSpec, client: u64) -> Result<u64, String> {
        if !valid_spawn(&spec.program, &spec.args) {
            return Err("refusing that program".into());
        }
        if self.slots.len() >= MAX_SESSIONS {
            return Err("too many mux sessions".into());
        }
        self.next += 1;
        let id = self.next;
        let command = command_display(&spec.program, &spec.args);
        self.slots.insert(
            id,
            Slot {
                title: spec.title.chars().take(120).collect(),
                command,
                cols: spec.cols.max(1),
                rows: spec.rows.max(1),
                screen: Vec::new(),
                attached_to: Some(client),
            },
        );
        Ok(id)
    }

    /// `Some(client)` when that window should receive the new bytes.
    fn note_output(&mut self, id: u64, bytes: &[u8]) -> Option<u64> {
        let slot = self.slots.get_mut(&id)?;
        push_tail(&mut slot.screen, bytes);
        slot.attached_to
    }

    fn detach(&mut self, id: u64) -> bool {
        let Some(slot) = self.slots.get_mut(&id) else {
            return false;
        };
        slot.attached_to = None;
        true
    }

    /// Leave every session `client` has on screen running, with no window.
    fn detach_client(&mut self, client: u64) {
        for slot in self.slots.values_mut() {
            if slot.attached_to == Some(client) {
                slot.attached_to = None;
            }
        }
    }

    fn list_detached(&self) -> Vec<SessionSnap> {
        let mut out: Vec<SessionSnap> = self
            .slots
            .iter()
            .filter(|(_, slot)| slot.attached_to.is_none())
            .map(|(&id, slot)| Self::snap_of(id, slot))
            .collect();
        // Disk-only sessions survive a server restart; offer them too. Their
        // ids are reserved, so a live slot never shares one.
        // The newest come first: one answer lists only so many.
        for (&id, snap) in self.saved.iter().rev() {
            if !self.slots.contains_key(&id) {
                out.push(snap.clone());
            }
        }
        out.truncate(MAX_SESSIONS);
        // The list shows names. What a session printed goes with its reattach,
        // and all of them together do not fit in one frame.
        for snap in &mut out {
            snap.screen = Vec::new();
        }
        out
    }

    fn reattach(&mut self, id: u64, client: u64) -> Option<SessionSnap> {
        if let Some(slot) = self.slots.get_mut(&id) {
            if slot.attached_to.is_some() {
                return None;
            }
            slot.attached_to = Some(client);
            return Some(Self::snap_of(id, slot));
        }
        // No live slot: a disk-only session restores read-only (dead).
        self.saved.get(&id).cloned()
    }

    fn kill(&mut self, id: u64) -> bool {
        self.slots.remove(&id).is_some() || self.saved.remove(&id).is_some()
    }

    fn child_gone(&mut self, id: u64) -> bool {
        self.slots.remove(&id).is_some()
    }

    fn attached_client(&self, id: u64) -> Option<u64> {
        self.slots.get(&id).and_then(|slot| slot.attached_to)
    }

    /// Sessions `client` still had on screen. Another window's sessions,
    /// and detached ones, stay.
    fn drop_client(&mut self, client: u64) -> Vec<u64> {
        let ids: Vec<u64> = self
            .slots
            .iter()
            .filter(|(_, slot)| slot.attached_to == Some(client))
            .map(|(&id, _)| id)
            .collect();
        for id in &ids {
            self.slots.remove(id);
        }
        ids
    }

    fn resize(&mut self, id: u64, cols: u16, rows: u16) -> bool {
        let Some(slot) = self.slots.get_mut(&id) else {
            return false;
        };
        slot.cols = cols.max(1);
        slot.rows = rows.max(1);
        true
    }
}

impl Default for MuxHub {
    fn default() -> Self {
        Self::new()
    }
}

struct Gate {
    ever_had: bool,
}

pub struct Outcome {
    pub replies: Vec<Message>,
    pub effects: Vec<Effect>,
    /// True when the last session is gone and the process should exit.
    /// A server that has never owned a session stays up, waiting for one.
    pub exit_now: bool,
}

fn wants_exit(gate: &Gate, hub: &MuxHub) -> bool {
    gate.ever_had && hub.alive() == 0
}

fn reduce(hub: &mut MuxHub, gate: &mut Gate, client: u64, msg: Message) -> Outcome {
    let mut replies = Vec::new();
    let mut effects = Vec::new();
    match msg {
        Message::Spawn { token, spec } => match hub.spawn(&spec, client) {
            Ok(id) => {
                gate.ever_had = true;
                effects.push(Effect::Start { id, spec });
                replies.push(Message::Spawned { token, id });
            }
            Err(message) => replies.push(Message::Fail { token, message }),
        },
        Message::Detach { id } => {
            if hub.detach(id) {
                if let Some(slot) = hub.slots.get(&id) {
                    effects.push(Effect::Persist {
                        snap: MuxHub::snap_of(id, slot),
                    });
                }
                replies.push(Message::Detached { id });
            } else {
                replies.push(Message::Missing { id });
            }
        }
        Message::List => replies.push(Message::Sessions {
            sessions: hub.list_detached(),
        }),
        Message::Reattach { id } => match hub.reattach(id, client) {
            Some(snap) => replies.push(Message::Reattached { snap }),
            None => replies.push(Message::Missing { id }),
        },
        Message::Kill { id } => {
            if hub.kill(id) {
                effects.push(Effect::Stop { id });
                // Clean up any disk snapshot (a detached-then-killed session,
                // or a disk-only restored one). No-op when nothing was saved.
                effects.push(Effect::Forget { id });
                replies.push(Message::Killed { id });
            } else {
                replies.push(Message::Missing { id });
            }
        }
        Message::Input { id, bytes } => {
            if hub.slots.contains_key(&id) {
                effects.push(Effect::Write { id, bytes });
            } else {
                replies.push(Message::Missing { id });
            }
        }
        Message::Resize { id, cols, rows } => {
            if hub.resize(id, cols, rows) {
                effects.push(Effect::Resize { id, cols, rows });
            } else {
                replies.push(Message::Missing { id });
            }
        }
        other => replies.push(Message::Error {
            message: format!("server ignores {other:?}"),
        }),
    }
    let exit_now = wants_exit(gate, hub);
    Outcome {
        replies,
        effects,
        exit_now,
    }
}

fn client_gone(hub: &mut MuxHub, client: u64) -> Outcome {
    let effects = hub
        .drop_client(client)
        .into_iter()
        .flat_map(|id| [Effect::Stop { id }, Effect::Forget { id }])
        .collect();
    // Detached sessions keep the process up. None at all and it leaves,
    // including a client that connected and started nothing.
    let exit_now = hub.alive() == 0;
    Outcome {
        replies: Vec::new(),
        effects,
        exit_now,
    }
}

fn valid_spawn(program: &str, args: &[String]) -> bool {
    !program.is_empty()
        && program.len() <= 1024
        && !program.starts_with('-')
        && !program.chars().any(|c| c.is_control())
        && args.len() <= 64
        && args
            .iter()
            .all(|arg| !arg.is_empty() && arg.len() <= 4096 && !arg.chars().any(|c| c.is_control()))
}

fn command_display(program: &str, args: &[String]) -> String {
    let mut line = program.to_string();
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    line
}

pub fn push_tail(tail: &mut Vec<u8>, chunk: &[u8]) {
    tail.extend_from_slice(chunk);
    if tail.len() <= TAIL_MAX {
        return;
    }
    let mut drop_n = tail.len() - TAIL_MAX;
    if let Some(rel) = tail[drop_n..].iter().take(4096).position(|&b| b == b'\n') {
        drop_n += rel + 1;
    }
    drop_n = safe_boundary(tail, drop_n);
    tail.drain(..drop_n.min(tail.len()));
}

/// Bytes a reattach may feed to a fresh terminal. The cut is on a UTF-8
/// boundary and not inside an escape sequence, and device queries are
/// removed so a stale `CSI 6n` is not answered into the live session.
/// Kitty graphics that would answer (`a=q`, or any command carrying `i`
/// with quiet other than 2) are held to that same rule: the image stays,
/// the reply does not get written into the session.
pub fn replay_bytes(input: &[u8]) -> Vec<u8> {
    let mut i = safe_boundary(input, 0);
    let mut out = Vec::with_capacity(input.len().saturating_sub(i));
    while i < input.len() {
        if input[i] == 0x1b {
            match escape_end(input, i) {
                Some(end) => {
                    if !is_query(&input[i..end]) {
                        out.extend_from_slice(&silence_kitty_reply(&input[i..end]));
                    }
                    i = end;
                    continue;
                }
                None => break,
            }
        }
        let width = utf8_width(input[i]);
        if width == 1 {
            out.push(input[i]);
            i += 1;
            continue;
        }
        if i + width <= input.len() && input[i + 1..i + width].iter().all(|b| is_utf8_cont(*b)) {
            out.extend_from_slice(&input[i..i + width]);
            i += width;
        } else {
            i += 1;
        }
    }
    out
}

fn is_utf8_cont(b: u8) -> bool {
    (b & 0xC0) == 0x80
}

fn utf8_width(lead: u8) -> usize {
    if lead < 0x80 {
        1
    } else if lead & 0xE0 == 0xC0 {
        2
    } else if lead & 0xF0 == 0xE0 {
        3
    } else if lead & 0xF8 == 0xF0 {
        4
    } else {
        1
    }
}

/// First index at or after `i` that is a character boundary and not inside
/// an escape that started before it.
fn safe_boundary(buf: &[u8], mut i: usize) -> usize {
    if i > buf.len() {
        return buf.len();
    }
    if let Some(end) = escape_covering(buf, i) {
        i = end;
    }
    while i < buf.len() && is_utf8_cont(buf[i]) {
        i += 1;
    }
    if let Some(end) = escape_covering(buf, i) {
        i = end;
    }
    i.min(buf.len())
}

fn escape_covering(buf: &[u8], i: usize) -> Option<usize> {
    let from = i.saturating_sub(4096);
    let mut last = None;
    let mut j = from;
    while j < i {
        if buf[j] == 0x1b {
            last = Some(j);
        }
        j += 1;
    }
    let esc = last?;
    let end = escape_end(buf, esc)?;
    (end > i).then_some(end)
}

fn escape_end(buf: &[u8], esc: usize) -> Option<usize> {
    if buf.get(esc) != Some(&0x1b) {
        return None;
    }
    let next = *buf.get(esc + 1)?;
    match next {
        b'[' => csi_end(buf, esc + 2),
        b']' | b'P' | b'X' | b'^' | b'_' => st_end(buf, esc + 2),
        _ => Some((esc + 2).min(buf.len())),
    }
}

fn csi_end(buf: &[u8], mut i: usize) -> Option<usize> {
    while i < buf.len() {
        let b = buf[i];
        i += 1;
        if (0x40..=0x7e).contains(&b) {
            return Some(i);
        }
        if !(0x20..0x40).contains(&b) {
            return Some(i);
        }
    }
    None
}

fn st_end(buf: &[u8], mut i: usize) -> Option<usize> {
    while i < buf.len() {
        if buf[i] == 0x07 {
            return Some(i + 1);
        }
        if buf[i] == 0x1b && buf.get(i + 1) == Some(&b'\\') {
            return Some(i + 2);
        }
        i += 1;
    }
    None
}

/// Device queries a fresh emulator would answer into the PTY: DSR, DA,
/// the kitty keyboard query, and OSC queries (`?`).
fn is_query(seq: &[u8]) -> bool {
    if seq.first() != Some(&0x1b) || seq.len() < 2 {
        return false;
    }
    match seq[1] {
        b'Z' => true,
        b'[' => {
            let final_b = *seq.last().unwrap_or(&0);
            final_b == b'n' || final_b == b'c' || (final_b == b'u' && seq.contains(&b'?'))
        }
        b']' => seq.contains(&b'?'),
        // Kitty protocol query (`a=q`). A transmit that only carries an id
        // is not a query; [`silence_kitty_reply`] stops that one answering.
        b'_' => kitty_action_is(seq, b'q'),
        _ => false,
    }
}

/// Kitty answers when the client sent `i` and quiet is not 2. Replay must
/// not write that answer into the live session, and it must still show the
/// image, so the command is kept with `q=2`.
fn silence_kitty_reply(seq: &[u8]) -> Vec<u8> {
    let Some(ctl) = kitty_control(seq) else {
        return seq.to_vec();
    };
    if control_value(ctl, b'i').is_none() || control_is(ctl, b'q', b"2") {
        return seq.to_vec();
    }
    let ctl_off = 3;
    let ctl_end = ctl_off + ctl.len();
    if let Some(rel) = key_value_index(ctl, b'q') {
        let at = ctl_off + rel;
        let val_end = seq[at..]
            .iter()
            .position(|&b| b == b',' || b == b';' || b == 0x07 || b == 0x1b)
            .map_or(seq.len(), |n| at + n);
        let mut out = Vec::with_capacity(seq.len());
        out.extend_from_slice(&seq[..at]);
        out.push(b'2');
        out.extend_from_slice(&seq[val_end..]);
        return out;
    }
    let mut out = Vec::with_capacity(seq.len() + 4);
    out.extend_from_slice(&seq[..ctl_end]);
    out.extend_from_slice(b",q=2");
    out.extend_from_slice(&seq[ctl_end..]);
    out
}

fn control_is(ctl: &[u8], key: u8, value: &[u8]) -> bool {
    let Some(rel) = key_value_index(ctl, key) else {
        return false;
    };
    let rest = &ctl[rel..];
    let end = rest.iter().position(|&b| b == b',').unwrap_or(rest.len());
    &rest[..end] == value
}

/// Control bytes of `APC G`, after `ESC _ G` and before `;` or the
/// terminator. `None` when this is not a Kitty graphics command.
fn kitty_control(seq: &[u8]) -> Option<&[u8]> {
    if seq.len() < 3 || seq[0] != 0x1b || seq[1] != b'_' || seq[2] != b'G' {
        return None;
    }
    let rest = &seq[3..];
    let end = rest
        .iter()
        .position(|&b| b == b';' || b == 0x07 || b == 0x1b)
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

fn kitty_action_is(seq: &[u8], action: u8) -> bool {
    kitty_control(seq)
        .and_then(|ctl| control_value(ctl, b'a'))
        .is_some_and(|value| value == action)
}

fn control_value(ctl: &[u8], key: u8) -> Option<u8> {
    key_value_index(ctl, key).and_then(|rel| ctl.get(rel).copied())
}

/// Index of the first value byte of `key=` in a comma-separated control.
fn key_value_index(ctl: &[u8], key: u8) -> Option<usize> {
    let mut i = 0;
    while i < ctl.len() {
        let start = i;
        let end = ctl[i..]
            .iter()
            .position(|&b| b == b',')
            .map_or(ctl.len(), |rel| i + rel);
        let part = &ctl[start..end];
        if part.len() >= 2 && part[0] == key && part[1] == b'=' {
            return Some(start + 2);
        }
        i = end + 1;
    }
    None
}

/// An elevated window must not own the mux. The pipe name is only the user
/// SID, so a Medium process of that user could otherwise ask a High server
/// to spawn a program.
pub fn mux_may_run(enabled: bool, elevated: bool) -> bool {
    enabled && !elevated
}

/// True when `owner` is the client's own SID. An empty SID never matches.
pub fn owner_is_client(owner: &[u8], client: &[u8]) -> bool {
    !client.is_empty() && owner == client
}

/// SDDL for the pipe: owned by that SID, with a protected DACL of one
/// allow-all ACE for that SID only. The owner is written out because the
/// default is the token's, and for a token in the Administrators group
/// that can be the group: the client's owner check would then refuse a
/// pipe this same user created.
/// `WD` (everyone), `BA` (admins) and a second ACE are not produced.
/// The SID must already be an `S-1-…` string; anything else is rejected so
/// a caller cannot smuggle extra ACEs through the SID text.
pub fn sddl_for_sid(sid: &str) -> Result<String, String> {
    if !sid.starts_with("S-1-")
        || sid.len() < 6
        || sid.len() > 184
        || !sid
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'S' | b'-'))
    {
        return Err("security identifier is not a single S-1 sid".into());
    }
    Ok(format!("O:{sid}D:P(A;;GA;;;{sid})"))
}

/// Later instances of the same pipe omit `FILE_FLAG_FIRST_PIPE_INSTANCE`
/// so a second window can connect while the first is still attached.
/// Every instance is overlapped and rejects remote clients.
pub fn server_instance_flags(first: bool) -> (u32, u32) {
    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const PIPE_TYPE_BYTE: u32 = 0;
    const PIPE_READMODE_BYTE: u32 = 0;
    const PIPE_WAIT: u32 = 0;
    let mut open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    (open, mode)
}

/// Enough instances for one pipe per window, not a single exclusive server.
pub fn pipe_max_instances() -> u32 {
    255
}

/// `SECURITY_SQOS_PRESENT`. The client identifies itself; it does not let
/// the server impersonate it.
pub const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
/// Impersonation level Identification, shifted into `dwFlagsAndAttributes`.
pub const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;

/// Flags for `CreateFileW` on the client end: a normal file, overlapped,
/// with identification-only QoS.
pub fn client_file_flags() -> u32 {
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION
}

pub fn encode_frame(msg: &Message, out: &mut Vec<u8>) {
    let start = out.len();
    out.extend_from_slice(&[0, 0, 0, 0]);
    encode_message(msg, out);
    let body = out.len() - start - 4;
    out[start..start + 4].copy_from_slice(&(body as u32).to_le_bytes());
}

#[cfg(test)]
pub fn decode_frame(buf: &[u8]) -> Result<Option<(Message, usize)>, &'static str> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let body_len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
    if body_len == 0 || body_len > MAX_FRAME {
        return Err("frame length");
    }
    if buf.len() < 4 + body_len {
        return Ok(None);
    }
    let msg = decode_message(&buf[4..4 + body_len])?;
    Ok(Some((msg, 4 + body_len)))
}

fn encode_message(msg: &Message, out: &mut Vec<u8>) {
    out.push(PROTO_VERSION);
    match msg {
        Message::Spawn { token, spec } => {
            out.push(1);
            put_u64(out, *token);
            put_spec(out, spec);
        }
        Message::Spawned { token, id } => {
            out.push(2);
            put_u64(out, *token);
            put_u64(out, *id);
        }
        Message::Fail { token, message } => {
            out.push(3);
            put_u64(out, *token);
            put_str(out, message);
        }
        Message::Detach { id } => {
            out.push(4);
            put_u64(out, *id);
        }
        Message::Detached { id } => {
            out.push(5);
            put_u64(out, *id);
        }
        Message::List => out.push(6),
        Message::Sessions { sessions } => {
            out.push(7);
            put_u32(out, sessions.len() as u32);
            for snap in sessions {
                put_snap(out, snap);
            }
        }
        Message::Reattach { id } => {
            out.push(8);
            put_u64(out, *id);
        }
        Message::Reattached { snap } => {
            out.push(9);
            put_snap(out, snap);
        }
        Message::Missing { id } => {
            out.push(10);
            put_u64(out, *id);
        }
        Message::Kill { id } => {
            out.push(11);
            put_u64(out, *id);
        }
        Message::Killed { id } => {
            out.push(12);
            put_u64(out, *id);
        }
        Message::Input { id, bytes } => {
            out.push(13);
            put_u64(out, *id);
            put_bytes(out, bytes);
        }
        Message::Output { id, bytes } => {
            out.push(14);
            put_u64(out, *id);
            put_bytes(out, bytes);
        }
        Message::Exit { id, code } => {
            out.push(15);
            put_u64(out, *id);
            put_u32(out, *code);
        }
        Message::Resize { id, cols, rows } => {
            out.push(16);
            put_u64(out, *id);
            put_u16(out, *cols);
            put_u16(out, *rows);
        }
        Message::Error { message } => {
            out.push(17);
            put_str(out, message);
        }
    }
}

fn decode_message(buf: &[u8]) -> Result<Message, &'static str> {
    let mut r = Reader { buf, i: 0 };
    let version = r.u8()?;
    if version != PROTO_VERSION {
        return Err("version");
    }
    let msg = match r.u8()? {
        1 => Message::Spawn {
            token: r.u64()?,
            spec: r.spec()?,
        },
        2 => Message::Spawned {
            token: r.u64()?,
            id: r.u64()?,
        },
        3 => Message::Fail {
            token: r.u64()?,
            message: r.str()?,
        },
        4 => Message::Detach { id: r.u64()? },
        5 => Message::Detached { id: r.u64()? },
        6 => Message::List,
        7 => {
            let n = r.u32()? as usize;
            if n > MAX_SESSIONS {
                return Err("session count");
            }
            let mut sessions = Vec::with_capacity(n);
            for _ in 0..n {
                sessions.push(r.snap()?);
            }
            Message::Sessions { sessions }
        }
        8 => Message::Reattach { id: r.u64()? },
        9 => Message::Reattached { snap: r.snap()? },
        10 => Message::Missing { id: r.u64()? },
        11 => Message::Kill { id: r.u64()? },
        12 => Message::Killed { id: r.u64()? },
        13 => Message::Input {
            id: r.u64()?,
            bytes: r.bytes()?,
        },
        14 => Message::Output {
            id: r.u64()?,
            bytes: r.bytes()?,
        },
        15 => Message::Exit {
            id: r.u64()?,
            code: r.u32()?,
        },
        16 => Message::Resize {
            id: r.u64()?,
            cols: r.u16()?,
            rows: r.u16()?,
        },
        17 => Message::Error { message: r.str()? },
        _ => return Err("opcode"),
    };
    if r.i != r.buf.len() {
        return Err("trailing");
    }
    Ok(msg)
}

struct Reader<'a> {
    buf: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn u8(&mut self) -> Result<u8, &'static str> {
        let b = *self.buf.get(self.i).ok_or("truncated")?;
        self.i += 1;
        Ok(b)
    }
    fn u16(&mut self) -> Result<u16, &'static str> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes(b.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, &'static str> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes(b.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, &'static str> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes(b.try_into().unwrap()))
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], &'static str> {
        let end = self.i.checked_add(n).ok_or("truncated")?;
        if end > self.buf.len() {
            return Err("truncated");
        }
        let slice = &self.buf[self.i..end];
        self.i = end;
        Ok(slice)
    }
    fn bytes(&mut self) -> Result<Vec<u8>, &'static str> {
        let n = self.u32()? as usize;
        if n > MAX_FRAME {
            return Err("blob");
        }
        Ok(self.take(n)?.to_vec())
    }
    fn str(&mut self) -> Result<String, &'static str> {
        let bytes = self.bytes()?;
        String::from_utf8(bytes).map_err(|_| "utf8")
    }
    fn spec(&mut self) -> Result<SpawnSpec, &'static str> {
        let cols = self.u16()?;
        let rows = self.u16()?;
        let title = self.str()?;
        let cwd = self.str()?;
        let program = self.str()?;
        let n = self.u32()? as usize;
        if n > 64 {
            return Err("argc");
        }
        let mut args = Vec::with_capacity(n);
        for _ in 0..n {
            args.push(self.str()?);
        }
        Ok(SpawnSpec {
            title,
            cwd,
            program,
            args,
            cols,
            rows,
        })
    }
    fn snap(&mut self) -> Result<SessionSnap, &'static str> {
        Ok(SessionSnap {
            id: self.u64()?,
            title: self.str()?,
            command: self.str()?,
            cols: self.u16()?,
            rows: self.u16()?,
            screen: self.bytes()?,
            dead: self.u8()? != 0,
        })
    }
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_u32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
}
fn put_str(out: &mut Vec<u8>, s: &str) {
    put_bytes(out, s.as_bytes());
}
fn put_spec(out: &mut Vec<u8>, spec: &SpawnSpec) {
    put_u16(out, spec.cols);
    put_u16(out, spec.rows);
    put_str(out, &spec.title);
    put_str(out, &spec.cwd);
    put_str(out, &spec.program);
    put_u32(out, spec.args.len() as u32);
    for arg in &spec.args {
        put_str(out, arg);
    }
}
fn put_snap(out: &mut Vec<u8>, snap: &SessionSnap) {
    put_u64(out, snap.id);
    put_str(out, &snap.title);
    put_str(out, &snap.command);
    put_u16(out, snap.cols);
    put_u16(out, snap.rows);
    put_bytes(out, &snap.screen);
    out.push(snap.dead as u8);
}

pub fn write_frame(mut w: impl Write, msg: &Message) -> std::io::Result<()> {
    let mut buf = Vec::new();
    encode_frame(msg, &mut buf);
    w.write_all(&buf)?;
    w.flush()
}

pub fn read_frame(r: &mut impl Read) -> std::io::Result<Message> {
    let mut len_b = [0u8; 4];
    r.read_exact(&mut len_b)?;
    let len = u32::from_le_bytes(len_b) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame length",
        ));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    decode_message(&body).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// The state machine the window talks to, in-process, speaking the real frames.
/// PTY bytes are injected with [`FakeMuxServer::inject_output`] instead of a ConPTY.
#[cfg(test)]
pub struct FakeMuxServer {
    hub: MuxHub,
    gate: Gate,
    pub effects: Vec<Effect>,
    pub exit_now: bool,
}

#[cfg(test)]
impl FakeMuxServer {
    pub fn new() -> Self {
        Self {
            hub: MuxHub::new(),
            gate: Gate { ever_had: false },
            effects: Vec::new(),
            exit_now: false,
        }
    }

    pub fn transact(&mut self, msg: Message) -> Vec<Message> {
        self.transact_as(1, msg)
    }

    /// `client` is the window. Two ids can be connected at once; disconnecting
    /// one kills only the sessions that window still had on screen.
    pub fn transact_as(&mut self, client: u64, msg: Message) -> Vec<Message> {
        let mut wire = Vec::new();
        encode_frame(&msg, &mut wire);
        let (decoded, n) = decode_frame(&wire).expect("frame").expect("complete");
        assert_eq!(n, wire.len());
        assert_eq!(decoded, msg);
        let outcome = reduce(&mut self.hub, &mut self.gate, client, decoded);
        self.effects.extend(outcome.effects);
        self.exit_now = outcome.exit_now;
        let mut back = Vec::new();
        for reply in &outcome.replies {
            encode_frame(reply, &mut back);
        }
        let mut got = Vec::new();
        let mut rest = back.as_slice();
        while !rest.is_empty() {
            let (m, used) = decode_frame(rest).expect("reply frame").expect("complete");
            got.push(m);
            rest = &rest[used..];
        }
        assert_eq!(got, outcome.replies);
        got
    }

    pub fn inject_output(&mut self, id: u64, bytes: &[u8]) {
        self.hub.note_output(id, bytes);
    }

    pub fn client_disconnected(&mut self) {
        self.disconnect(1);
    }

    pub fn disconnect(&mut self, client: u64) {
        let outcome = client_gone(&mut self.hub, client);
        self.effects.extend(outcome.effects);
        self.exit_now = outcome.exit_now;
    }

    /// The child ended with `code`. The message is what the server writes;
    /// the code is the process status, not a constant.
    pub fn child_exited(&mut self, id: u64, code: u32) -> Message {
        self.hub.child_gone(id);
        self.exit_now = wants_exit(&self.gate, &self.hub);
        Message::Exit { id, code }
    }
}

#[cfg(test)]
impl Default for FakeMuxServer {
    fn default() -> Self {
        Self::new()
    }
}

/// Ends of a server session, as the window's pane wants them.
pub struct Attached {
    pub id: u64,
    pub title: String,
    pub command: String,
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub on_resize: Box<dyn Fn(u16, u16) + Send + Sync>,
    pub on_kill: Box<dyn FnOnce() + Send>,
    /// Cleared to detach: the kill hook then leaves the server process alone.
    pub armed: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct MuxClient {
    tx: mpsc::Sender<Cmd>,
    alive: Arc<AtomicBool>,
}

enum Cmd {
    Spawn {
        spec: SpawnSpec,
        done: mpsc::Sender<Result<Attached, String>>,
    },
    Reattach {
        id: u64,
        done: mpsc::Sender<Result<Attached, String>>,
    },
    Detach {
        id: u64,
        done: mpsc::Sender<Result<(), String>>,
    },
    Kill {
        id: u64,
    },
    List {
        done: mpsc::Sender<Result<Vec<SessionSnap>, String>>,
    },
    Input {
        id: u64,
        bytes: Vec<u8>,
    },
    Resize {
        id: u64,
        cols: u16,
        rows: u16,
    },
    /// The pipe broke: nothing more can be sent.
    Closed,
}

struct ChanRead {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for ChanRead {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(next) => {
                    self.buf = next;
                    self.pos = 0;
                    if self.buf.is_empty() {
                        continue;
                    }
                }
                Err(_) => return Ok(0),
            }
        }
        let n = (self.buf.len() - self.pos).min(out.len());
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

struct MuxWrite {
    id: u64,
    tx: mpsc::Sender<Cmd>,
}

impl Write for MuxWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let buf = &buf[..buf.len().min(INPUT_FRAME)];
        self.tx
            .send(Cmd::Input {
                id: self.id,
                bytes: buf.to_vec(),
            })
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::BrokenPipe, "mux server is gone")
            })?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl MuxClient {
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn spawn(&self, spec: SpawnSpec) -> Result<Attached, String> {
        let (done, rx) = mpsc::channel();
        self.tx
            .send(Cmd::Spawn { spec, done })
            .map_err(|_| "mux client stopped".to_string())?;
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "mux server did not answer spawn".to_string())?
    }

    pub fn reattach(&self, id: u64) -> Result<Attached, String> {
        let (done, rx) = mpsc::channel();
        self.tx
            .send(Cmd::Reattach { id, done })
            .map_err(|_| "mux client stopped".to_string())?;
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "mux server did not answer reattach".to_string())?
    }

    pub fn detach(&self, id: u64) -> Result<(), String> {
        let (done, rx) = mpsc::channel();
        self.tx
            .send(Cmd::Detach { id, done })
            .map_err(|_| "mux client stopped".to_string())?;
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "mux server did not answer detach".to_string())?
    }

    pub fn kill_remote(&self, id: u64) {
        let _ = self.tx.send(Cmd::Kill { id });
    }

    pub fn list(&self) -> Result<Vec<SessionSnap>, String> {
        let (done, rx) = mpsc::channel();
        self.tx
            .send(Cmd::List { done })
            .map_err(|_| "mux client stopped".to_string())?;
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "mux server did not answer list".to_string())?
    }
}

fn finish_attached(
    id: u64,
    title: String,
    command: String,
    output: mpsc::Receiver<Vec<u8>>,
    tx: mpsc::Sender<Cmd>,
    dead: bool,
) -> Attached {
    // A dead (disk-only) restore is read-only history: closing the pane must
    // not delete the snapshot (only an explicit Kill does), so it is unarmed.
    let armed = Arc::new(AtomicBool::new(!dead));
    let armed_kill = Arc::clone(&armed);
    let kill_tx = tx.clone();
    let resize_tx = tx.clone();
    Attached {
        id,
        title,
        command,
        reader: Box::new(ChanRead {
            rx: output,
            buf: Vec::new(),
            pos: 0,
        }),
        writer: Box::new(MuxWrite { id, tx }),
        on_resize: Box::new(move |cols, rows| {
            let _ = resize_tx.send(Cmd::Resize { id, cols, rows });
        }),
        on_kill: Box::new(move || {
            if armed_kill.swap(false, Ordering::Relaxed) {
                let _ = kill_tx.send(Cmd::Kill { id });
            }
        }),
        armed,
    }
}

/// Entry point for `bayan --mux-server`.
pub fn run_mux_server() -> Result<(), String> {
    // Unknown elevation is treated as elevated: a failed check must not
    // leave an admin server on a Medium-accessible pipe.
    if !mux_may_run(true, crate::elevate::process_is_elevated()) {
        return Err("the mux server does not run in an elevated process".into());
    }
    #[cfg(windows)]
    {
        os::run()
    }
    #[cfg(not(windows))]
    {
        Err("the mux server listens on a Windows named pipe".into())
    }
}

/// Dial the current user's pipe, starting the server process if it is down.
/// `enabled` false does not dial and does not spawn (`Launch::None`).
pub fn connect_or_spawn(enabled: bool) -> Result<MuxClient, String> {
    if !mux_may_run(enabled, crate::elevate::process_is_elevated())
        || server_launch(enabled, false) == Launch::None
    {
        return Err("mux is disabled".into());
    }
    #[cfg(windows)]
    {
        os::connect_or_spawn()
    }
    #[cfg(not(windows))]
    {
        Err("the mux client dials a Windows named pipe".into())
    }
}

#[cfg(windows)]
pub(crate) mod os {
    use super::*;
    use std::collections::HashMap;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::HANDLE;

    const REPLY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    /// What [`history_writer`] takes.
    type History = (u64, Option<Vec<u8>>);

    pub fn run() -> Result<(), String> {
        let (tx, rx) = mpsc::channel::<Ev>();
        let mut hub = MuxHub::new();
        // Restore disk-only sessions saved by a previous server (reconnect
        // after a restart) and reserve their ids.
        hub.load_saved();
        // Bounded longer disk history, written off the pipe path. A full queue
        // drops chunks (best-effort) so disk I/O never backpressures the PTY.
        let (hist_tx, hist_rx) = mpsc::sync_channel::<History>(HISTORY_QUEUE);
        let history = std::thread::Builder::new()
            .name("bayan-mux-history".into())
            .spawn(move || history_writer(hist_rx));
        let mut gate = Gate { ever_had: false };
        let mut lives: HashMap<u64, Live> = HashMap::new();
        let mut clients: HashMap<u64, Link> = HashMap::new();
        let mut next_client = 1u64;
        let mut first_instance = true;
        let mut accepting = false;
        let mut accept_fails = 0u32;
        begin_accept(&tx, first_instance, &mut accepting);
        while let Ok(ev) = rx.recv() {
            match ev {
                Ev::Connected(pipe) => {
                    accepting = false;
                    accept_fails = 0;
                    let client = next_client;
                    next_client += 1;
                    match Link::open(client, pipe, &tx) {
                        Ok(link) => {
                            clients.insert(client, link);
                            if first_instance {
                                // the only server, and no session yet
                                forget_orphans(&saved_dir());
                            }
                            // The name is claimed. Later instances must not use
                            // FILE_FLAG_FIRST_PIPE_INSTANCE.
                            first_instance = false;
                            // The next window connects on its own instance
                            // instead of waiting for this one to leave.
                            begin_accept(&tx, first_instance, &mut accepting);
                        }
                        Err(error) => {
                            let _ = tx.send(Ev::AcceptErr(error));
                        }
                    }
                }
                Ev::Frame { client, msg } => {
                    let mut outcome = reduce(&mut hub, &mut gate, client, msg);
                    if let Err(message) = apply(&mut lives, &tx, &hist_tx, &mut outcome.effects) {
                        if let Some(Message::Spawned { token, id }) = outcome
                            .replies
                            .iter()
                            .find(|m| matches!(m, Message::Spawned { .. }))
                            .cloned()
                        {
                            hub.kill(id);
                            if hub.alive() == 0 {
                                gate.ever_had = false;
                            }
                            outcome.replies = vec![Message::Fail { token, message }];
                            outcome.exit_now = false;
                        }
                    }
                    for reply in outcome.replies {
                        send(&mut clients, &mut hub, client, reply);
                    }
                    if outcome.exit_now || (gate.ever_had && hub.alive() == 0) {
                        break;
                    }
                }
                Ev::Output(id, bytes) => {
                    // Best-effort longer disk history; never blocks the pipe.
                    // A session that was just ended still has some on the way.
                    if hub.slots.contains_key(&id) {
                        let _ = hist_tx.try_send((id, Some(bytes.clone())));
                    }
                    if let Some(client) = hub.note_output(id, &bytes) {
                        send(
                            &mut clients,
                            &mut hub,
                            client,
                            Message::Output { id, bytes },
                        );
                    }
                }
                Ev::ChildGone(id) => {
                    let code = exit_code_of(lives.get_mut(&id));
                    let dest = hub.attached_client(id);
                    if hub.child_gone(id) {
                        lives.remove(&id);
                        let _ = hist_tx.send((id, None));
                        if let Some(client) = dest {
                            send(&mut clients, &mut hub, client, Message::Exit { id, code });
                        }
                    }
                    if gate.ever_had && hub.alive() == 0 {
                        break;
                    }
                }
                Ev::Eof { client } => {
                    clients.remove(&client);
                    let outcome = client_gone(&mut hub, client);
                    let mut effects = outcome.effects;
                    let _ = apply(&mut lives, &tx, &hist_tx, &mut effects);
                    if outcome.exit_now {
                        break;
                    }
                    begin_accept(&tx, first_instance, &mut accepting);
                }
                Ev::AcceptErr(error) => {
                    accepting = false;
                    accept_fails += 1;
                    // Nobody left to keep, or the pipe never came up: leave.
                    // Detached sessions retry; a name clash can clear.
                    if hub.alive() == 0 && clients.is_empty() && (gate.ever_had || accept_fails > 8)
                    {
                        return Err(error);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    begin_accept(&tx, first_instance, &mut accepting);
                }
            }
        }
        // what still waits, deletions above all, is done before the process ends
        drop(hist_tx);
        if let Ok(history) = history {
            let _ = history.join();
        }
        Ok(())
    }

    fn begin_accept(tx: &mpsc::Sender<Ev>, first_instance: bool, accepting: &mut bool) {
        if *accepting {
            return;
        }
        *accepting = true;
        start_acceptor(tx.clone(), first_instance);
    }

    fn exit_code_of(live: Option<&mut Live>) -> u32 {
        live.and_then(|live| live.child.try_wait().ok().flatten())
            .map(|status| status.exit_code())
            .unwrap_or(1)
    }

    /// One connected window: the queue its writer thread drains, and the
    /// pipe, kept so a window that stops reading can be disconnected.
    struct Link {
        queue: mpsc::SyncSender<Message>,
        pipe: PipeEnd,
    }

    impl Link {
        /// Start the reader and the writer for `pipe`.
        fn open(client: u64, pipe: PipeEnd, tx: &mpsc::Sender<Ev>) -> Result<Self, String> {
            let read = pipe.try_clone()?;
            let mut write = pipe.try_clone()?;
            let (queue, frames) = mpsc::sync_channel::<Message>(CLIENT_QUEUE);
            let tx = tx.clone();
            spawn_named("bayan-mux-read", move || reader_loop(client, read, tx))?;
            spawn_named("bayan-mux-write", move || {
                for frame in frames {
                    if write_frame(&mut write, &frame).is_err() {
                        break;
                    }
                }
            })?;
            Ok(Self { queue, pipe })
        }
    }

    fn spawn_named(name: &str, f: impl FnOnce() + Send + 'static) -> Result<(), String> {
        std::thread::Builder::new()
            .name(name.into())
            .spawn(f)
            .map(drop)
            .map_err(|e| e.to_string())
    }

    /// Queue `msg` for `client` without waiting on its pipe. A window whose
    /// queue is full has stopped reading: it is disconnected, and what it
    /// had on screen stays in the server, detached. A window whose writer
    /// has ended is on its way out, and its reader reports that.
    fn send(clients: &mut HashMap<u64, Link>, hub: &mut MuxHub, client: u64, msg: Message) {
        let Some(link) = clients.get(&client) else {
            return;
        };
        match link.queue.try_send(msg) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Disconnected(_)) => {
                clients.remove(&client);
            }
            Err(mpsc::TrySendError::Full(_)) => {
                hub.detach_client(client);
                if let Some(link) = clients.remove(&client) {
                    link.pipe.disconnect();
                }
            }
        }
    }

    enum Ev {
        Connected(PipeEnd),
        Frame { client: u64, msg: Message },
        Eof { client: u64 },
        Output(u64, Vec<u8>),
        ChildGone(u64),
        AcceptErr(String),
    }

    struct Live {
        writer: Box<dyn Write + Send>,
        master: Box<dyn portable_pty::MasterPty + Send>,
        child: Box<dyn portable_pty::Child + Send + Sync>,
    }

    fn reader_loop(client: u64, mut read: PipeEnd, tx: mpsc::Sender<Ev>) {
        loop {
            match read_frame(&mut read) {
                Ok(msg) => {
                    if tx.send(Ev::Frame { client, msg }).is_err() {
                        break;
                    }
                }
                Err(_) => {
                    let _ = tx.send(Ev::Eof { client });
                    break;
                }
            }
        }
    }

    fn apply(
        lives: &mut HashMap<u64, Live>,
        tx: &mpsc::Sender<Ev>,
        history: &mpsc::SyncSender<History>,
        effects: &mut Vec<Effect>,
    ) -> Result<(), String> {
        for effect in effects.drain(..) {
            match effect {
                Effect::Start { id, spec } => {
                    let (live, mut reader) = start_pty(&spec)?;
                    let tx2 = tx.clone();
                    let _ = std::thread::Builder::new()
                        .name("bayan-mux-pty".into())
                        .spawn(move || {
                            let mut buf = [0u8; 8192];
                            loop {
                                match reader.read(&mut buf) {
                                    Ok(0) | Err(_) => {
                                        let _ = tx2.send(Ev::ChildGone(id));
                                        break;
                                    }
                                    Ok(n) => {
                                        if tx2.send(Ev::Output(id, buf[..n].to_vec())).is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                        });
                    lives.insert(id, live);
                }
                Effect::Stop { id } => {
                    if let Some(mut live) = lives.remove(&id) {
                        let _ = live.child.kill();
                    }
                }
                Effect::Write { id, bytes } => {
                    if let Some(live) = lives.get_mut(&id) {
                        let _ = live.writer.write_all(&bytes);
                        let _ = live.writer.flush();
                    }
                }
                Effect::Resize { id, cols, rows } => {
                    if let Some(live) = lives.get(&id) {
                        let _ = live.master.resize(portable_pty::PtySize {
                            rows,
                            cols,
                            pixel_width: 0,
                            pixel_height: 0,
                        });
                    }
                }
                Effect::Persist { snap } => save_saved(&snap),
                Effect::Forget { id } => {
                    let _ = history.send((id, None));
                }
            }
        }
        Ok(())
    }

    fn start_pty(spec: &SpawnSpec) -> Result<(Live, Box<dyn Read + Send>), String> {
        let pty = portable_pty::native_pty_system();
        let pair = pty
            .openpty(portable_pty::PtySize {
                rows: spec.rows.max(1),
                cols: spec.cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| e.to_string())?;
        let mut cmd = portable_pty::CommandBuilder::new(&spec.program);
        for arg in &spec.args {
            cmd.arg(arg);
        }
        if let Some(dir) = crate::term::accept_local_cwd(&spec.cwd) {
            if crate::term::usable_spawn_dir(&dir) {
                cmd.cwd(dir);
            }
        }
        cmd.env("TERM_PROGRAM", "Bayan");
        cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
        cmd.env("COLORTERM", "truecolor");
        let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
        Ok((
            Live {
                writer,
                master: pair.master,
                child,
            },
            reader,
        ))
    }

    fn start_acceptor(tx: mpsc::Sender<Ev>, first: bool) {
        let _ = std::thread::Builder::new()
            .name("bayan-mux-accept".into())
            .spawn(move || match create_connected_pipe(first) {
                Ok(pipe) => {
                    let _ = tx.send(Ev::Connected(pipe));
                }
                Err(e) => {
                    let _ = tx.send(Ev::AcceptErr(e));
                }
            });
    }

    pub fn connect_or_spawn() -> Result<MuxClient, String> {
        if let Ok(client) = MuxClient::dial() {
            return Ok(client);
        }
        spawn_server_process()?;
        let mut last = "mux server did not accept a connection".to_string();
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            match MuxClient::dial() {
                Ok(client) => return Ok(client),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn spawn_server_process() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--mux-server")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.spawn().map_err(|e| e.to_string())?;
        Ok(())
    }

    type Routes = Arc<Mutex<HashMap<u64, mpsc::Sender<Vec<u8>>>>>;

    impl MuxClient {
        fn dial() -> Result<Self, String> {
            let write = connect_pipe()?;
            let mut read = write.try_clone()?;
            let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
            let (control_tx, control_rx) = mpsc::channel::<Message>();
            let routes: Routes = Arc::new(Mutex::new(HashMap::new()));
            let pending: Routes = Arc::new(Mutex::new(HashMap::new()));
            let alive = Arc::new(AtomicBool::new(true));
            let alive_read = Arc::clone(&alive);
            let routes_read = Arc::clone(&routes);
            let pending_read = Arc::clone(&pending);
            let closed = cmd_tx.clone();
            std::thread::Builder::new()
                .name("bayan-mux-client-read".into())
                .spawn(move || loop {
                    match read_frame(&mut read) {
                        Ok(msg) => {
                            dispatch_incoming(msg, &routes_read, &pending_read, &control_tx);
                        }
                        Err(_) => {
                            alive_read.store(false, Ordering::Relaxed);
                            let _ = control_tx.send(Message::Error {
                                message: "mux pipe closed".into(),
                            });
                            // Each pane's reader ends, so the pane says that
                            // its session is gone instead of standing still.
                            lock_map(&pending_read).clear();
                            lock_map(&routes_read).clear();
                            let _ = closed.send(Cmd::Closed);
                            break;
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
            let cmd_for_thread = cmd_tx.clone();
            std::thread::Builder::new()
                .name("bayan-mux-client".into())
                .spawn(move || {
                    command_loop(write, cmd_rx, control_rx, routes, pending, cmd_for_thread)
                })
                .map_err(|e| e.to_string())?;
            Ok(MuxClient { tx: cmd_tx, alive })
        }
    }

    fn lock_map(map: &Routes) -> std::sync::MutexGuard<'_, HashMap<u64, mpsc::Sender<Vec<u8>>>> {
        map.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn dispatch_incoming(
        msg: Message,
        routes: &Routes,
        pending: &Routes,
        control: &mpsc::Sender<Message>,
    ) {
        match msg {
            Message::Output { id, bytes } => {
                if let Some(tx) = lock_map(routes).get(&id) {
                    let _ = tx.send(bytes);
                }
            }
            Message::Spawned { token, id } => {
                if let Some(tx) = lock_map(pending).remove(&token) {
                    lock_map(routes).insert(id, tx);
                }
                let _ = control.send(Message::Spawned { token, id });
            }
            Message::Reattached { snap } => {
                let id = snap.id;
                let dead = snap.dead;
                if let Some(tx) = lock_map(pending).remove(&id) {
                    let _ = tx.send(snap.screen.clone());
                    if !dead {
                        lock_map(routes).insert(id, tx);
                    }
                    // A dead (disk-only) restore drops the route here, so the
                    // reader EOFs after the saved tail: a read-only history pane.
                }
                let _ = control.send(Message::Reattached { snap });
            }
            Message::Exit { id, code } => {
                lock_map(routes).remove(&id);
                let _ = control.send(Message::Exit { id, code });
            }
            other => {
                let _ = control.send(other);
            }
        }
    }

    fn command_loop(
        mut write: PipeEnd,
        cmd_rx: mpsc::Receiver<Cmd>,
        control_rx: mpsc::Receiver<Message>,
        routes: Routes,
        pending: Routes,
        cmd_tx: mpsc::Sender<Cmd>,
    ) {
        let mut token = 1u64;
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                // from here on a write fails, instead of vanishing
                Cmd::Closed => break,
                Cmd::Spawn { spec, done } => {
                    token = token.wrapping_add(1);
                    let (out_tx, out_rx) = mpsc::channel();
                    lock_map(&pending).insert(token, out_tx);
                    let title = spec.title.clone();
                    let command = command_display(&spec.program, &spec.args);
                    let result = (|| {
                        write_frame(&mut write, &Message::Spawn { token, spec })
                            .map_err(|e| e.to_string())?;
                        match wait_reply(&control_rx, |m| {
                            matches!(
                                m,
                                Message::Spawned { token: t, .. } | Message::Fail { token: t, .. }
                                    if *t == token
                            )
                        })? {
                            Message::Spawned { id, .. } => Ok(finish_attached(
                                id,
                                title,
                                command,
                                out_rx,
                                cmd_tx.clone(),
                                false,
                            )),
                            Message::Fail { message, .. } => Err(message),
                            _ => Err("unexpected spawn reply".into()),
                        }
                    })();
                    if result.is_err() {
                        lock_map(&pending).remove(&token);
                    }
                    let _ = done.send(result);
                }
                Cmd::Reattach { id, done } => {
                    let (out_tx, out_rx) = mpsc::channel();
                    lock_map(&pending).insert(id, out_tx);
                    let result = (|| {
                        write_frame(&mut write, &Message::Reattach { id })
                            .map_err(|e| e.to_string())?;
                        match wait_reply(&control_rx, |m| {
                            matches!(m, Message::Reattached { snap } if snap.id == id)
                                || matches!(m, Message::Missing { id: m } if *m == id)
                        })? {
                            Message::Reattached { snap } => {
                                let dead = snap.dead;
                                Ok(finish_attached(
                                    snap.id,
                                    snap.title,
                                    snap.command,
                                    out_rx,
                                    cmd_tx.clone(),
                                    dead,
                                ))
                            }
                            Message::Missing { .. } => Err("session is not detached".into()),
                            _ => Err("unexpected reattach reply".into()),
                        }
                    })();
                    if result.is_err() {
                        lock_map(&pending).remove(&id);
                    }
                    let _ = done.send(result);
                }
                Cmd::Detach { id, done } => {
                    lock_map(&routes).remove(&id);
                    let result = (|| {
                        write_frame(&mut write, &Message::Detach { id })
                            .map_err(|e| e.to_string())?;
                        match wait_reply(&control_rx, |m| {
                            matches!(m, Message::Detached { id: d } if *d == id)
                                || matches!(m, Message::Missing { id: m } if *m == id)
                        })? {
                            Message::Detached { .. } => Ok(()),
                            Message::Missing { .. } => Err("no such session".into()),
                            _ => Err("unexpected detach reply".into()),
                        }
                    })();
                    let _ = done.send(result);
                }
                Cmd::Kill { id } => {
                    lock_map(&routes).remove(&id);
                    if write_frame(&mut write, &Message::Kill { id }).is_ok() {
                        let _ = wait_reply(&control_rx, |m| {
                            matches!(m, Message::Killed { id: k } if *k == id)
                                || matches!(m, Message::Missing { id: m } if *m == id)
                        });
                    }
                }
                Cmd::List { done } => {
                    let result = (|| {
                        write_frame(&mut write, &Message::List).map_err(|e| e.to_string())?;
                        match wait_reply(&control_rx, |m| matches!(m, Message::Sessions { .. }))? {
                            Message::Sessions { sessions } => Ok(sessions),
                            _ => Err("unexpected list reply".into()),
                        }
                    })();
                    let _ = done.send(result);
                }
                Cmd::Input { id, bytes } => {
                    let _ = write_frame(&mut write, &Message::Input { id, bytes });
                }
                Cmd::Resize { id, cols, rows } => {
                    let _ = write_frame(&mut write, &Message::Resize { id, cols, rows });
                }
            }
        }
    }

    fn wait_reply(
        rx: &mpsc::Receiver<Message>,
        pred: impl Fn(&Message) -> bool,
    ) -> Result<Message, String> {
        let deadline = std::time::Instant::now() + REPLY_WAIT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err("mux server timed out".into());
            }
            match rx.recv_timeout(left) {
                Ok(msg) if pred(&msg) => return Ok(msg),
                Ok(Message::Error { message }) => return Err(message),
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => return Err("mux server timed out".into()),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("mux pipe closed".into());
                }
            }
        }
    }

    /// One end of the mux pipe. The handle is overlapped, so a read parked
    /// on one clone does not hold up a write on another. Each clone has its
    /// own event, and each call waits for its own operation to finish.
    pub(super) struct PipeEnd {
        handle: Arc<OwnedHandle>,
        event: OwnedHandle,
    }

    impl PipeEnd {
        /// Take ownership of a pipe handle opened with `FILE_FLAG_OVERLAPPED`.
        fn from_overlapped(handle: HANDLE) -> Result<Self, String> {
            // SAFETY: the caller hands over an open handle nothing else owns.
            let handle = unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) };
            Ok(Self {
                handle: Arc::new(handle),
                event: new_event()?,
            })
        }

        pub(super) fn try_clone(&self) -> Result<Self, String> {
            Ok(Self {
                handle: Arc::clone(&self.handle),
                event: new_event()?,
            })
        }

        /// Start one overlapped operation and wait for it. Returns the
        /// bytes it moved.
        fn transfer(
            &self,
            start: impl FnOnce(HANDLE, *mut windows_sys::Win32::System::IO::OVERLAPPED) -> i32,
        ) -> std::io::Result<usize> {
            use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
            const ERROR_IO_PENDING: u32 = 997;
            let handle = self.as_raw_handle() as HANDLE;
            let mut overlapped = OVERLAPPED {
                hEvent: self.event.as_raw_handle() as HANDLE,
                ..Default::default()
            };
            if start(handle, &mut overlapped) == 0 {
                let err = last_error();
                if err != ERROR_IO_PENDING {
                    return Err(std::io::Error::from_raw_os_error(err as i32));
                }
            }
            let mut moved = 0u32;
            // SAFETY: `overlapped` and the caller's buffer outlive the
            // operation, because this call blocks until it has finished.
            // The event belongs to this clone, so no other operation
            // signals it.
            let done = unsafe { GetOverlappedResult(handle, &overlapped, &mut moved, 1) };
            if done == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(moved as usize)
        }

        /// Wait for a client on a listening instance. `ERROR_PIPE_CONNECTED`
        /// means the client won the race, which is success.
        pub(super) fn accept(&self) -> Result<(), String> {
            use windows_sys::Win32::System::Pipes::ConnectNamedPipe;
            const ERROR_PIPE_CONNECTED: i32 = 535;
            let connected = self.transfer(|handle, overlapped| {
                // SAFETY: the handle is a pipe instance from CreateNamedPipeW,
                // and `transfer` keeps the OVERLAPPED alive until the connect ends.
                unsafe { ConnectNamedPipe(handle, overlapped) }
            });
            match connected {
                Ok(_) => Ok(()),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED) => Ok(()),
                Err(e) => Err(format!("ConnectNamedPipe failed ({e})")),
            }
        }

        /// Drop the client from the server end. Its pending reads and
        /// writes fail, and the window sees the pipe close.
        fn disconnect(&self) {
            // SAFETY: the handle is a live server end of the pipe.
            unsafe {
                windows_sys::Win32::System::Pipes::DisconnectNamedPipe(
                    self.as_raw_handle() as HANDLE
                );
            }
        }
    }

    impl AsRawHandle for PipeEnd {
        fn as_raw_handle(&self) -> RawHandle {
            self.handle.as_raw_handle()
        }
    }

    impl Read for PipeEnd {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            use windows_sys::Win32::Storage::FileSystem::ReadFile;
            const ERROR_BROKEN_PIPE: i32 = 109;
            let len = buf.len().min(u32::MAX as usize) as u32;
            // SAFETY: `buf` is writable for `len` bytes and outlives the
            // operation, which `transfer` waits for.
            let read = self.transfer(|handle, overlapped| unsafe {
                ReadFile(
                    handle,
                    buf.as_mut_ptr(),
                    len,
                    std::ptr::null_mut(),
                    overlapped,
                )
            });
            match read {
                // The other end closed: that is end of file, as on any pipe.
                Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE) => Ok(0),
                other => other,
            }
        }
    }

    impl Write for PipeEnd {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            use windows_sys::Win32::Storage::FileSystem::WriteFile;
            let len = buf.len().min(u32::MAX as usize) as u32;
            // SAFETY: `buf` is readable for `len` bytes and outlives the
            // operation, which `transfer` waits for.
            self.transfer(|handle, overlapped| unsafe {
                WriteFile(handle, buf.as_ptr(), len, std::ptr::null_mut(), overlapped)
            })
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A manual-reset event, unsignalled, for one end's overlapped calls.
    fn new_event() -> Result<OwnedHandle, String> {
        use windows_sys::Win32::System::Threading::CreateEventW;
        // SAFETY: no name and no security attributes; the handle is ours.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(format!("CreateEventW failed ({})", last_error()));
        }
        // SAFETY: `event` is a fresh handle nothing else owns.
        Ok(unsafe { OwnedHandle::from_raw_handle(event as RawHandle) })
    }

    fn connect_pipe() -> Result<PipeEnd, String> {
        open_and_verify(&production_pipe_name()?)
    }

    /// Open `name` and refuse it unless the owner and the server process
    /// are the current user. This is the check `dial` runs.
    fn open_and_verify(name: &str) -> Result<PipeEnd, String> {
        let wide = wstr(name);
        // SAFETY: `wide` is NUL-terminated and lives for the call. WaitNamedPipeW
        // only reads the name. A miss is fine: CreateFileW reports it.
        unsafe {
            windows_sys::Win32::System::Pipes::WaitNamedPipeW(wide.as_ptr(), 200);
        }
        // The owner check runs before this function returns the pipe to a
        // caller that would type into it.
        let pipe = PipeEnd::from_overlapped(create_file_pipe(&wide)?)?;
        verify_server(&pipe, &current_user_sid()?)?;
        Ok(pipe)
    }

    /// Test hook: the same open the window uses, against a chosen name.
    #[cfg(test)]
    pub(super) fn dial_name(name: &str) -> Result<PipeEnd, String> {
        open_and_verify(name)
    }

    fn create_connected_pipe(first: bool) -> Result<PipeEnd, String> {
        let name = production_pipe_name()?;
        let pipe = PipeEnd::from_overlapped(create_named_pipe(&name, first)?)?;
        pipe.accept()?;
        Ok(pipe)
    }

    #[cfg(test)]
    pub(super) struct SecuredPipe {
        pub pipe: PipeEnd,
        pub mode: u32,
        pub sid: Vec<u8>,
    }

    #[cfg(test)]
    pub(super) fn listen_secured(name: &str) -> Result<SecuredPipe, String> {
        let sid = current_user_sid()?;
        let (_open, mode) = server_instance_flags(true);
        let handle = create_named_pipe(name, true)?;
        Ok(SecuredPipe {
            pipe: PipeEnd::from_overlapped(handle)?,
            mode,
            sid,
        })
    }

    pub(crate) fn current_user_sid() -> Result<Vec<u8>, String> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Security::{
            GetLengthSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        // SAFETY: GetCurrentProcess is this process. TOKEN_QUERY needs no
        // extra rights. The SID pointer addresses `buf`, which stays alive
        // until the bytes are copied and the token handle is closed.
        unsafe {
            let mut token = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(format!("OpenProcessToken failed ({})", last_error()));
            }
            let mut needed = 0u32;
            // The first call sizes the buffer. Failure with no length is real.
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
            if needed == 0 {
                CloseHandle(token);
                return Err("GetTokenInformation returned no length".into());
            }
            // u64s, not bytes: TOKEN_USER starts with a pointer.
            let mut buf = vec![0u64; needed.div_ceil(8) as usize];
            if GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            ) == 0
            {
                CloseHandle(token);
                return Err(format!("GetTokenInformation failed ({})", last_error()));
            }
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let len = GetLengthSid(user.User.Sid) as usize;
            if len == 0 || len > 256 {
                CloseHandle(token);
                return Err("token user sid has no length".into());
            }
            let bytes = std::slice::from_raw_parts(user.User.Sid as *const u8, len).to_vec();
            CloseHandle(token);
            Ok(bytes)
        }
    }

    /// True when the pipe's DACL is exactly one allow ACE and that ACE is `sid`.
    #[cfg(test)]
    pub(super) fn dacl_is_only(pipe: &PipeEnd, sid: &[u8]) -> Result<bool, String> {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
        use windows_sys::Win32::Security::{GetAce, ACL};
        const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
        const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
        // SAFETY: `pipe` is a live pipe handle. GetSecurityInfo allocates
        // `sd`; the DACL pointer addresses memory inside that block, and
        // LocalFree releases the block after the ACE bytes are compared.
        unsafe {
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let mut sd = std::ptr::null_mut();
            let err = GetSecurityInfo(
                pipe.as_raw_handle() as _,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            );
            if err != 0 || dacl.is_null() {
                if !sd.is_null() {
                    LocalFree(sd as _);
                }
                return Err(format!("GetSecurityInfo failed ({err})"));
            }
            let count = (*dacl).AceCount as u32;
            let mut only = count == 1;
            if only {
                let mut ace = std::ptr::null_mut();
                if GetAce(dacl, 0, &mut ace) == 0 || ace.is_null() {
                    only = false;
                } else {
                    let raw = ace as *const u8;
                    let ace_type = *raw;
                    let ace_size = u16::from_le_bytes([*raw.add(2), *raw.add(3)]) as usize;
                    if ace_type != ACCESS_ALLOWED_ACE_TYPE || ace_size < 8 + sid.len() {
                        only = false;
                    } else {
                        let got = std::slice::from_raw_parts(raw.add(8), sid.len());
                        only = got == sid;
                    }
                }
            }
            LocalFree(sd as _);
            Ok(only)
        }
    }

    /// The current user's SID as a validated `S-1-…` string. Shared with
    /// the control API, which names its own pipe after the same SID.
    pub(crate) fn user_sid_string() -> Result<String, String> {
        let sid = current_user_sid()?;
        let mut wide_ptr = std::ptr::null_mut();
        // SAFETY: `sid` is a token SID we just copied. The API allocates the
        // string; LocalFree releases it.
        let ok = unsafe {
            windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW(
                sid.as_ptr() as _,
                &mut wide_ptr,
            )
        };
        if ok == 0 || wide_ptr.is_null() {
            return Err(format!("ConvertSidToStringSidW failed ({})", last_error()));
        }
        let text = wide_to_string(wide_ptr);
        // SAFETY: ConvertSidToStringSidW allocated `wide_ptr`. The text is
        // already copied into `text`, so this frees only that allocation.
        unsafe { windows_sys::Win32::Foundation::LocalFree(wide_ptr as _) };
        if sddl_for_sid(&text).is_err() {
            return Err("token sid did not render as S-1-…".into());
        }
        Ok(text)
    }

    fn production_pipe_name() -> Result<String, String> {
        let text = user_sid_string()?;
        let name = format!(r"\\.\pipe\bayan-mux-{text}");
        // Tests must never dial a real user's per-account mux server.
        #[cfg(test)]
        let name = format!("{name}-test-{}", std::process::id());
        Ok(name)
    }

    fn create_named_pipe(
        name: &str,
        first: bool,
    ) -> Result<windows_sys::Win32::Foundation::HANDLE, String> {
        let (open_mode, pipe_mode) = server_instance_flags(first);
        create_secured_pipe(name, open_mode, pipe_mode, pipe_max_instances())
    }

    /// One pipe instance whose DACL is exactly one allow ACE for the
    /// current user's SID, owner written out. The flags are the caller's
    /// (the mux is overlapped; the control API is synchronous), but the
    /// security descriptor exists in this one place.
    pub(crate) fn create_secured_pipe(
        name: &str,
        open_mode: u32,
        pipe_mode: u32,
        instances: u32,
    ) -> Result<windows_sys::Win32::Foundation::HANDLE, String> {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
        use windows_sys::Win32::System::Pipes::CreateNamedPipeW;
        let sid_text = user_sid_string()?;
        let sddl = sddl_for_sid(&sid_text)?;
        let sddl_w = wstr(&sddl);
        let mut sd = std::ptr::null_mut();
        let mut sd_size = 0u32;
        // SAFETY: `sddl_w` is NUL-terminated. The API allocates `sd`.
        let made = unsafe {
            windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_w.as_ptr(),
                1,
                &mut sd,
                &mut sd_size,
            )
        };
        if made == 0 || sd.is_null() {
            return Err(format!(
                "ConvertStringSecurityDescriptor failed ({})",
                last_error()
            ));
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let name_w = wstr(name);
        // SAFETY: both wide strings and `sa` (pointing at `sd`) live for the
        // call. The descriptor is copied onto the pipe object. The first
        // instance is the one that sets `FILE_FLAG_FIRST_PIPE_INSTANCE`.
        let handle = unsafe {
            CreateNamedPipeW(
                name_w.as_ptr(),
                open_mode,
                pipe_mode,
                instances,
                64 * 1024,
                64 * 1024,
                0,
                &sa,
            )
        };
        // SAFETY: ConvertStringSecurityDescriptor allocated `sd`, and
        // CreateNamedPipeW has already copied it onto the pipe.
        unsafe { LocalFree(sd as _) };
        if handle.is_null() || handle == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return Err(format!("CreateNamedPipeW failed ({})", last_error()));
        }
        Ok(handle)
    }

    fn create_file_pipe(name: &[u16]) -> Result<windows_sys::Win32::Foundation::HANDLE, String> {
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};
        const GENERIC_READ: u32 = 0x8000_0000;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        // SAFETY: `name` is NUL-terminated. A null security descriptor means
        // the client's own token. `client_file_flags` asks for identification
        // QoS, so the server cannot impersonate this process.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                client_file_flags(),
                std::ptr::null_mut(),
            )
        };
        if handle.is_null() || handle == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return Err(format!(
                "CreateFileW on the mux pipe failed ({})",
                last_error()
            ));
        }
        Ok(handle)
    }

    fn wstr(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn wide_to_string(wide: *const u16) -> String {
        let mut n = 0usize;
        // SAFETY: `wide` is a NUL-terminated string just returned by
        // ConvertSidToStringSidW, and the walk stops at 200 units.
        unsafe {
            while *wide.add(n) != 0 {
                n += 1;
                if n > 200 {
                    break;
                }
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(wide, n))
        }
    }

    /// The pipe's owner and the server process token must both be `client_sid`.
    /// Anything else — another account's pipe, or a process we cannot query —
    /// is refused, so keystrokes are not sent to an impersonator.
    pub(crate) fn verify_server(pipe: &impl AsRawHandle, client_sid: &[u8]) -> Result<(), String> {
        let owner = pipe_owner_sid(pipe)?;
        if !owner_is_client(&owner, client_sid) {
            return Err("pipe owner is not this user".into());
        }
        let server = server_process_user(pipe)?;
        if !owner_is_client(&server, client_sid) {
            return Err("pipe server process is not this user".into());
        }
        Ok(())
    }

    fn pipe_owner_sid(pipe: &impl AsRawHandle) -> Result<Vec<u8>, String> {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
        const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
        // SAFETY: `pipe` is a live pipe. GetSecurityInfo allocates `sd`; the
        // owner pointer addresses memory inside that block, copied before free.
        unsafe {
            let mut owner = std::ptr::null_mut();
            let mut sd = std::ptr::null_mut();
            let err = GetSecurityInfo(
                pipe.as_raw_handle() as _,
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut sd,
            );
            if err != 0 || owner.is_null() {
                if !sd.is_null() {
                    LocalFree(sd as _);
                }
                return Err(format!("GetSecurityInfo(owner) failed ({err})"));
            }
            let bytes = sid_bytes(owner);
            LocalFree(sd as _);
            if bytes.is_empty() {
                return Err("pipe owner sid is empty".into());
            }
            Ok(bytes)
        }
    }

    fn server_process_user(pipe: &impl AsRawHandle) -> Result<Vec<u8>, String> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY};
        use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
        use windows_sys::Win32::System::Threading::{OpenProcess, OpenProcessToken};
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        // SAFETY: the pipe handle is live. The process and token handles are
        // closed before return. The SID is copied out of the token buffer.
        unsafe {
            let mut pid = 0u32;
            if GetNamedPipeServerProcessId(pipe.as_raw_handle() as _, &mut pid) == 0 || pid == 0 {
                return Err(format!(
                    "GetNamedPipeServerProcessId failed ({})",
                    last_error()
                ));
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return Err(format!(
                    "OpenProcess of the pipe server failed ({})",
                    last_error()
                ));
            }
            let mut token = std::ptr::null_mut();
            let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token);
            CloseHandle(process);
            if opened == 0 {
                return Err(format!(
                    "OpenProcessToken of the pipe server failed ({})",
                    last_error()
                ));
            }
            let mut needed = 0u32;
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
            if needed == 0 {
                CloseHandle(token);
                return Err("server token has no user".into());
            }
            // u64s, not bytes: TOKEN_USER starts with a pointer.
            let mut buf = vec![0u64; needed.div_ceil(8) as usize];
            if GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            ) == 0
            {
                CloseHandle(token);
                return Err(format!(
                    "GetTokenInformation(server) failed ({})",
                    last_error()
                ));
            }
            let user = &*(buf.as_ptr() as *const windows_sys::Win32::Security::TOKEN_USER);
            let bytes = sid_bytes(user.User.Sid);
            CloseHandle(token);
            if bytes.is_empty() {
                return Err("server user sid is empty".into());
            }
            Ok(bytes)
        }
    }

    /// # Safety
    /// `sid` is a valid SID pointer that stays alive for the copy.
    unsafe fn sid_bytes(sid: *mut std::ffi::c_void) -> Vec<u8> {
        let len = windows_sys::Win32::Security::GetLengthSid(sid) as usize;
        if len == 0 || len > 256 {
            return Vec::new();
        }
        std::slice::from_raw_parts(sid as *const u8, len).to_vec()
    }

    fn last_error() -> u32 {
        // SAFETY: GetLastError reads thread-local state and takes no pointers.
        unsafe { windows_sys::Win32::Foundation::GetLastError() }
    }
    #[cfg(test)]
    mod live_tests {
        use super::*;

        #[test]
        #[ignore = "live ConPTY child and a standard Windows token; run explicitly with BAYAN_TEST_PYTHON and BAYAN_TEST_OUTPUT"]
        fn native_mux_survives_detach_and_reattach() {
            assert!(
                !crate::elevate::process_is_elevated(),
                "live mux must run under a standard token"
            );
            assert!(MuxClient::dial().is_err(), "test pipe must be unused");
            std::thread::spawn(|| run().expect("live mux server"));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let client = loop {
                if let Ok(client) = MuxClient::dial() {
                    break client;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "server did not listen"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            };
            let root = std::path::PathBuf::from(
                std::env::var_os("BAYAN_TEST_OUTPUT").expect("output directory"),
            );
            std::fs::create_dir_all(&root).unwrap();
            for name in [
                "counter.json",
                "counter.tmp",
                "pty-output.log",
                "result.json",
            ] {
                let path = root.join(name);
                if path.exists() {
                    std::fs::remove_file(path).unwrap();
                }
            }
            let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            let attached = client
                .spawn(SpawnSpec {
                    title: "Bayan live mux fixture".into(),
                    cwd: manifest.display().to_string(),
                    program: std::env::var("BAYAN_TEST_PYTHON").expect("Python interpreter"),
                    args: vec![
                        "-u".into(),
                        manifest
                            .join("tests/fixtures/mux_live_counter.py")
                            .display()
                            .to_string(),
                        root.display().to_string(),
                        manifest
                            .join("tests/fixtures/mixed-arabic-english.txt")
                            .display()
                            .to_string(),
                    ],
                    cols: 100,
                    rows: 30,
                })
                .expect("spawn through real mux");
            let id = attached.id;
            struct Cleanup(MuxClient, u64);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    self.0.kill_remote(self.1);
                }
            }
            let _cleanup = Cleanup(client.clone(), id);
            let (output, chunks) = mpsc::channel();
            let mut reader = attached.reader;
            let output_log = root.join("pty-output.log");
            std::thread::spawn(move || {
                let mut buf = [0; 8192];
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut file) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&output_log)
                    {
                        let _ = file.write_all(&buf[..n]);
                    }
                    if output.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            let mut writer = attached.writer;
            let mut bytes = Vec::new();
            // Inbox ConPTY asks the terminal for its initial cursor. A real
            // Bayan window answers this through its VT parser; this headless
            // client supplies that same report before the child can start.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut cursor_reported = false;
            while !root.join("counter.json").exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "ConPTY child did not start"
                );
                if let Ok(chunk) = chunks.recv_timeout(std::time::Duration::from_millis(100)) {
                    bytes.extend(chunk);
                    if !cursor_reported && bytes.windows(4).any(|p| p == b"\x1b[6n") {
                        writer.write_all(b"\x1b[1;1R").unwrap();
                        cursor_reported = true;
                    }
                }
            }
            writer.write_all(b"MUX-INPUT-ONE\r").unwrap();
            let read_state = || -> serde_json::Value {
                serde_json::from_slice(&std::fs::read(root.join("counter.json")).unwrap()).unwrap()
            };
            let wait = |label: &str, ready: &dyn Fn() -> bool| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !ready() {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "live mux condition timed out: {label}"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(30));
                }
            };
            wait("counter starts", &|| root.join("counter.json").exists());
            wait("first input reaches child", &|| {
                read_state()["echo"] == "MUX-INPUT-ONE"
            });
            let before = read_state();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !String::from_utf8_lossy(&bytes).contains("انتهى التقرير") {
                assert!(
                    std::time::Instant::now() < deadline,
                    "mixed corpus never reached client"
                );
                bytes.extend(
                    chunks
                        .recv_timeout(std::time::Duration::from_millis(500))
                        .expect("mux output"),
                );
            }
            attached.armed.store(false, Ordering::SeqCst);
            client.detach(id).unwrap();
            wait("counter advances detached", &|| {
                read_state()["tick"].as_u64().unwrap() > before["tick"].as_u64().unwrap() + 2
            });
            assert!(client.list().unwrap().iter().any(|s| s.id == id));
            let second = MuxClient::dial().unwrap();
            let mut resumed = second.reattach(id).unwrap();
            (resumed.on_resize)(83, 23);
            resumed.writer.write_all(b"MUX-INPUT-TWO\r").unwrap();
            wait("reattach input and resize", &|| {
                read_state()["echo"] == "MUX-INPUT-TWO" && read_state()["cols"] == 83
            });
            let after = read_state();
            assert_eq!(before["pid"], after["pid"]);
            assert_eq!(after["rows"], 23);
            resumed.armed.store(false, Ordering::SeqCst);
            second.kill_remote(id);
            let result = serde_json::json!({"before": before, "after": after, "same_process": true,
                "mixed_corpus_received": true, "detached_listed": true, "resized": true});
            std::fs::write(
                root.join("result.json"),
                serde_json::to_vec_pretty(&result).unwrap(),
            )
            .unwrap();
            println!("{result}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec(program: &str) -> SpawnSpec {
        SpawnSpec {
            title: "example.com".into(),
            cwd: String::new(),
            program: program.into(),
            args: vec!["--".into(), "example.com".into()],
            cols: 80,
            rows: 24,
        }
    }

    #[test]
    fn protocol_messages_round_trip() {
        let messages = vec![
            Message::List,
            Message::Spawn {
                token: 7,
                spec: sample_spec(r"C:\Windows\System32\OpenSSH\ssh.exe"),
            },
            Message::Spawned { token: 7, id: 3 },
            Message::Fail {
                token: 7,
                message: "no".into(),
            },
            Message::Detach { id: 3 },
            Message::Detached { id: 3 },
            Message::Sessions {
                sessions: vec![SessionSnap {
                    id: 3,
                    title: "example.com".into(),
                    command: "ssh.exe -- example.com".into(),
                    cols: 80,
                    rows: 24,
                    screen: b"hello\r\n\x00\xff".to_vec(),
                    dead: false,
                }],
            },
            Message::Reattach { id: 3 },
            Message::Reattached {
                snap: SessionSnap {
                    id: 3,
                    title: "example.com".into(),
                    command: "ssh".into(),
                    cols: 40,
                    rows: 10,
                    screen: vec![0, 1, 2, 255],
                    dead: true,
                },
            },
            Message::Missing { id: 9 },
            Message::Kill { id: 3 },
            Message::Killed { id: 3 },
            Message::Input {
                id: 3,
                bytes: b"ls\r".to_vec(),
            },
            Message::Output {
                id: 3,
                bytes: b"ok".to_vec(),
            },
            Message::Exit { id: 3, code: 1 },
            Message::Resize {
                id: 3,
                cols: 100,
                rows: 30,
            },
            Message::Error {
                message: "x".into(),
            },
        ];
        for msg in messages {
            let mut buf = Vec::new();
            encode_frame(&msg, &mut buf);
            let (back, n) = decode_frame(&buf).unwrap().unwrap();
            assert_eq!(n, buf.len());
            assert_eq!(back, msg);
            let mut cursor = std::io::Cursor::new(buf);
            assert_eq!(read_frame(&mut cursor).unwrap(), msg);
        }
        assert!(decode_frame(&[1, 0, 0, 0]).is_err() || decode_frame(&[0, 0, 0, 0]).is_err());
        assert!(decode_frame(&[4, 0, 0, 0, 9, 1, 2, 3]).is_err());
    }

    #[test]
    fn detach_list_reattach_on_the_in_process_server() {
        let mut srv = FakeMuxServer::new();
        let replies = srv.transact(Message::Spawn {
            token: 1,
            spec: sample_spec(r"C:\Windows\System32\OpenSSH\ssh.exe"),
        });
        let id = match &replies[0] {
            Message::Spawned { id, token } => {
                assert_eq!(*token, 1);
                *id
            }
            other => panic!("spawn reply {other:?}"),
        };
        assert!(srv
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Start { id: i, .. } if *i == id)));
        srv.inject_output(id, b"banner\r\n");
        let replies = srv.transact(Message::Detach { id });
        assert_eq!(replies, vec![Message::Detached { id }]);
        assert!(!srv.exit_now, "a detached session keeps the server");
        let replies = srv.transact(Message::List);
        let Message::Sessions { sessions } = &replies[0] else {
            panic!("list {replies:?}");
        };
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, id);
        assert_eq!(sessions[0].title, "example.com");
        assert!(sessions[0].screen.is_empty(), "the list is only names");
        let replies = srv.transact(Message::Reattach { id });
        let Message::Reattached { snap } = &replies[0] else {
            panic!("reattach {replies:?}");
        };
        assert_eq!(snap.screen, b"banner\r\n");
        assert_eq!(snap.title, "example.com");
        let replies = srv.transact(Message::List);
        let Message::Sessions { sessions } = &replies[0] else {
            panic!("list after reattach {replies:?}");
        };
        assert!(
            sessions.is_empty(),
            "an attached session is not in the detached list"
        );
    }

    #[test]
    fn server_exits_when_the_last_session_ends() {
        let mut srv = FakeMuxServer::new();
        assert!(!srv.exit_now);
        let replies = srv.transact(Message::Spawn {
            token: 1,
            spec: sample_spec("ssh.exe"),
        });
        let Message::Spawned { id, .. } = replies[0] else {
            panic!("spawn");
        };
        assert!(!srv.exit_now);
        srv.transact(Message::Detach { id });
        assert!(!srv.exit_now, "detach is not the end of the session");
        let replies = srv.transact(Message::Kill { id });
        assert_eq!(replies, vec![Message::Killed { id }]);
        assert!(srv.exit_now, "no sessions left");
        assert!(srv
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Stop { id: i } if *i == id)));
    }

    #[test]
    fn closing_the_client_keeps_detached_sessions_and_stops_without_them() {
        let mut srv = FakeMuxServer::new();
        let spawn = |srv: &mut FakeMuxServer, token| match &srv.transact(Message::Spawn {
            token,
            spec: sample_spec("ssh.exe"),
        })[0]
        {
            Message::Spawned { id, .. } => *id,
            other => panic!("{other:?}"),
        };
        let detached = spawn(&mut srv, 1);
        let attached = spawn(&mut srv, 2);
        srv.transact(Message::Detach { id: detached });
        srv.client_disconnected();
        assert!(!srv.exit_now, "the detached session is still alive");
        assert!(srv
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Stop { id } if *id == attached)));
        assert!(!srv
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Stop { id } if *id == detached)));
        srv.transact(Message::Kill { id: detached });
        assert!(srv.exit_now);
    }

    #[test]
    fn detach_emits_a_persist_effect() {
        let mut hub = MuxHub::new();
        let mut gate = Gate { ever_had: false };
        let id = hub.spawn(&sample_spec("ssh.exe"), 1).expect("spawn");
        let out = reduce(&mut hub, &mut gate, 1, Message::Detach { id });
        assert!(out
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Persist { snap } if snap.id == id)));
    }

    fn saved_snap(id: u64, screen: &[u8]) -> SessionSnap {
        SessionSnap {
            id,
            title: format!("session {id}"),
            command: "ssh.exe".into(),
            cols: 80,
            rows: 24,
            screen: screen.to_vec(),
            dead: false,
        }
    }

    #[test]
    fn load_saved_restores_dead_sessions_and_reserves_ids() {
        let dir = std::env::temp_dir().join(format!("bayan-mux-reg-{}", std::process::id()));
        save_to(&dir, &saved_snap(3, b"three")).expect("save 3");
        save_to(&dir, &saved_snap(5, b"five")).expect("save 5");
        let mut hub = MuxHub::new();
        hub.load_saved_from(&dir);
        let listed = hub.list_detached();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().all(|s| s.dead), "saved sessions restore dead");
        // A new live session must land above every restored id (no collision).
        let live = hub.spawn(&sample_spec("ssh.exe"), 1).expect("spawn");
        assert_eq!(live, 6);
        // The live detached session and the two dead ones all list.
        reduce(
            &mut hub,
            &mut Gate { ever_had: false },
            1,
            Message::Detach { id: live },
        );
        assert_eq!(hub.list_detached().len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reattach_dead_replays_the_saved_tail() {
        let dir = std::env::temp_dir().join(format!("bayan-mux-dead-{}", std::process::id()));
        save_to(&dir, &saved_snap(3, b"history\r\n")).expect("save");
        let mut hub = MuxHub::new();
        hub.load_saved_from(&dir);
        let out = reduce(
            &mut hub,
            &mut Gate { ever_had: false },
            1,
            Message::Reattach { id: 3 },
        );
        let Some(Message::Reattached { snap }) = out.replies.first() else {
            panic!("expected Reattached, got {:?}", out.replies);
        };
        assert!(snap.dead);
        assert_eq!(snap.screen, b"history\r\n");
        // Restoring is read-only: the session stays in the dead registry.
        assert_eq!(hub.list_detached().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_list_and_a_long_history_fit_in_their_frames() {
        let mut hub = MuxHub::new();
        for id in 1..=40 {
            hub.saved
                .insert(id, saved_snap(id, &vec![b'x'; DISK_HISTORY_MAX]));
        }
        let sessions = hub.list_detached();
        assert_eq!(sessions.len(), MAX_SESSIONS);
        assert_eq!(sessions[0].id, 40, "the newest are listed");
        let snap = hub.reattach(40, 1).unwrap();
        assert_eq!(snap.screen.len(), DISK_HISTORY_MAX);
        for msg in [Message::Sessions { sessions }, Message::Reattached { snap }] {
            let mut wire = Vec::new();
            encode_frame(&msg, &mut wire);
            assert_eq!(read_frame(&mut wire.as_slice()).unwrap(), msg);
        }
    }

    #[test]
    fn a_long_paste_is_sent_in_parts() {
        let (tx, rx) = mpsc::channel();
        let mut write = MuxWrite { id: 1, tx };
        write.write_all(&vec![b'p'; 3 * INPUT_FRAME + 5]).unwrap();
        let sizes: Vec<usize> = rx
            .try_iter()
            .map(|cmd| match cmd {
                Cmd::Input { bytes, .. } => bytes.len(),
                _ => panic!("only input"),
            })
            .collect();
        assert_eq!(sizes, [INPUT_FRAME, INPUT_FRAME, INPUT_FRAME, 5]);
    }

    #[test]
    fn output_without_a_snapshot_is_deleted() {
        let dir = std::env::temp_dir().join(format!("bayan-mux-orphan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        save_to(&dir, &saved_snap(1, b"one")).unwrap();
        for id in [1, 2] {
            append_history(&dir, id, b"out", DISK_HISTORY_MAX, ROTATE_SLACK);
        }
        forget_orphans(&dir);
        assert!(dir.join("1.log").exists() && !dir.join("2.log").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kill_saved_emits_forget_and_removes_it() {
        let dir = std::env::temp_dir().join(format!("bayan-mux-kill-{}", std::process::id()));
        save_to(&dir, &saved_snap(3, b"x")).expect("save");
        let mut hub = MuxHub::new();
        hub.load_saved_from(&dir);
        let out = reduce(
            &mut hub,
            &mut Gate { ever_had: false },
            1,
            Message::Kill { id: 3 },
        );
        assert!(matches!(
            out.replies.first(),
            Some(Message::Killed { id: 3 })
        ));
        assert!(out
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Forget { id: 3 })));
        assert!(hub.list_detached().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_reattach_is_not_dead() {
        let mut hub = MuxHub::new();
        let mut gate = Gate { ever_had: false };
        let id = hub.spawn(&sample_spec("ssh.exe"), 1).expect("spawn");
        reduce(&mut hub, &mut gate, 1, Message::Detach { id });
        let out = reduce(&mut hub, &mut gate, 2, Message::Reattach { id });
        let Some(Message::Reattached { snap }) = out.replies.first() else {
            panic!("expected Reattached");
        };
        assert!(!snap.dead, "a live reattach stays live");
    }

    #[test]
    fn an_old_snapshot_without_dead_loads_as_live() {
        let dir = std::env::temp_dir().join(format!("bayan-mux-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        // A pre-`dead` file: the field is absent and must default to false.
        std::fs::write(
            dir.join("9.json"),
            r#"{"id":9,"title":"t","command":"ssh.exe","cols":80,"rows":24,"screen":[104,105]}"#,
        )
        .expect("write");
        let snap = load_from(&dir, 9).expect("load");
        assert!(!snap.dead);
        assert_eq!(snap.screen, b"hi");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_history_tail_keeps_the_last_max_bytes() {
        let dir = std::env::temp_dir().join(format!("bayan-mux-hist-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let data: Vec<u8> = (0..200u8).collect();
        std::fs::write(dir.join("4.log"), &data).expect("write");
        assert_eq!(
            read_history_tail(&dir, 4, 100).unwrap(),
            data[100..].to_vec()
        );
        assert_eq!(read_history_tail(&dir, 4, 500).unwrap(), data);
        assert!(read_history_tail(&dir, 5, 100).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_history_rotates_back_to_the_bound() {
        let dir = std::env::temp_dir().join(format!("bayan-mux-rot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        // max 100, slack 10: appending past 110 rotates to the last 100 bytes.
        append_history(&dir, 4, &[0u8; 80], 100, 10);
        assert_eq!(std::fs::metadata(dir.join("4.log")).unwrap().len(), 80);
        append_history(&dir, 4, &[1u8; 80], 100, 10);
        let after = std::fs::read(dir.join("4.log")).unwrap();
        // 160 bytes > 110 → keep the last 100: 20 zeros then 80 ones.
        let mut expected = vec![0u8; 20];
        expected.extend(vec![1u8; 80]);
        assert_eq!(after, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_saved_replays_the_longer_disk_ring() {
        let dir = std::env::temp_dir().join(format!("bayan-mux-ring-{}", std::process::id()));
        // JSON tail is short; the ring holds a longer history.
        save_to(&dir, &saved_snap(3, b"tail")).expect("save");
        std::fs::write(dir.join("3.log"), b"a longer bounded history\r\n").expect("ring");
        let mut hub = MuxHub::new();
        hub.load_saved_from(&dir);
        let listed = hub.list_detached();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].dead);
        let snap = hub.reattach(3, 1).unwrap();
        assert_eq!(snap.screen, b"a longer bounded history\r\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_tail_round_trips_through_disk() {
        let dir = std::env::temp_dir().join(format!("bayan-mux-test-{}", std::process::id()));
        let snap = SessionSnap {
            id: 7,
            title: "t".into(),
            command: "ssh.exe".into(),
            cols: 80,
            rows: 24,
            screen: b"hello\x1b[0m".to_vec(),
            dead: false,
        };
        save_to(&dir, &snap).expect("save");
        let back = load_from(&dir, 7).expect("load");
        assert_eq!(back, snap);
        assert!(load_from(&dir, 8).is_none());
        // forget deletes the snapshot; a second forget is a harmless no-op.
        forget_from(&dir, 7);
        assert!(load_from(&dir, 7).is_none());
        forget_from(&dir, 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mux_disabled_does_not_spawn_a_server() {
        assert_eq!(server_launch(false, false), Launch::None);
        assert_eq!(server_launch(false, true), Launch::None);
        assert_eq!(server_launch(true, true), Launch::Connect);
        assert_eq!(server_launch(true, false), Launch::Spawn);
        let mut spawned = false;
        let mut probed = false;
        let up = connect_if_enabled(
            false,
            || {
                probed = true;
                true
            },
            || spawned = true,
        );
        assert!(!up);
        assert!(!spawned);
        assert!(!probed, "a disabled mux does not touch the pipe");
        let mut spawned = false;
        let up = connect_if_enabled(true, || false, || spawned = true);
        assert!(!up, "spawn still needs the second connect to succeed");
        assert!(spawned);
        let labels = palette_labels(false);
        assert_eq!(labels, vec![crate::ssh::label_open()]);
        assert!(palette_labels(true).contains(&label_detach()));
        assert!(palette_labels(true).contains(&label_reattach()));
        crate::lang::set(crate::lang::Lang::Ar);
        assert_eq!(label_detach(), "فصل الجلسة");
        assert_eq!(label_reattach(), "إعادة الاتصال");
        assert_eq!(label_kill(), "إنهاء الجلسة");
    }

    #[test]
    fn sddl_allows_only_the_given_sid_and_the_pipe_rejects_remote_clients() {
        let sddl = sddl_for_sid("S-1-5-21-1-2-3-1001").unwrap();
        assert_eq!(
            sddl,
            "O:S-1-5-21-1-2-3-1001D:P(A;;GA;;;S-1-5-21-1-2-3-1001)"
        );
        assert_eq!(sddl.matches("(A;").count(), 1);
        assert!(!sddl.contains("WD"), "everyone");
        assert!(!sddl.contains("BA"), "builtin admins");
        assert!(sddl_for_sid("Everyone").is_err());
        assert!(sddl_for_sid("S-1-5-21-1;WD").is_err());
        assert!(sddl_for_sid("S-1-5-21-1)(A;;GA;;;WD").is_err());
        let (_open, mode) = server_instance_flags(true);
        assert_eq!(
            mode & PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_REJECT_REMOTE_CLIENTS
        );
        let (open, _) = server_instance_flags(true);
        assert_ne!(open & 0x0008_0000, 0, "first pipe instance");
    }

    #[test]
    fn option_like_programs_are_not_spawned() {
        let mut srv = FakeMuxServer::new();
        let replies = srv.transact(Message::Spawn {
            token: 1,
            spec: SpawnSpec {
                title: "x".into(),
                cwd: String::new(),
                program: "-oProxyCommand=calc".into(),
                args: vec![],
                cols: 80,
                rows: 24,
            },
        });
        assert!(matches!(replies[0], Message::Fail { .. }));
        assert!(!srv.exit_now);
        assert!(srv.effects.is_empty());
    }

    /// A secured listening instance on a fresh name, and the window's end
    /// of it, opened and checked the way `dial` does.
    #[cfg(windows)]
    fn connected_pipe() -> (os::SecuredPipe, os::PipeEnd) {
        let name = format!(
            r"\\.\pipe\bayan-mux-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let listening = os::listen_secured(&name).expect("create the pipe");
        let server = listening.pipe.try_clone().expect("clone the server end");
        let accept = std::thread::spawn(move || server.accept());
        let client = os::dial_name(&name).unwrap_or_else(|error| {
            panic!("a pipe we created must pass the server check: {error}")
        });
        accept
            .join()
            .expect("accept thread")
            .expect("ConnectNamedPipe");
        (listening, client)
    }

    #[cfg(windows)]
    #[test]
    fn pipe_security_descriptor_allows_only_the_current_user_and_rejects_remote_clients() {
        let sid = os::current_user_sid().expect("token user sid");
        let (listening, client) = connected_pipe();
        assert_eq!(
            listening.mode & PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_REJECT_REMOTE_CLIENTS,
            "CreateNamedPipeW is given PIPE_REJECT_REMOTE_CLIENTS"
        );
        assert_eq!(listening.sid, sid);
        assert!(
            os::dacl_is_only(&listening.pipe, &sid).expect("read the DACL"),
            "DACL must be one allow ACE for the token user and nobody else"
        );
        let mut foreign = sid.clone();
        let last = foreign.last_mut().unwrap();
        *last ^= 0xff;
        if foreign == sid {
            foreign.push(1);
        }
        assert!(
            os::verify_server(&client, &foreign).is_err(),
            "dial must refuse a pipe whose expected owner is not the client"
        );
    }

    /// The window and the server each keep one thread parked in a read and
    /// write from another. On a synchronous handle the write waits for that
    /// read, so the first frame in either direction would never leave.
    #[cfg(windows)]
    #[test]
    fn a_read_parked_on_a_pipe_end_does_not_hold_up_a_write_on_it() {
        let (listening, client) = connected_pipe();
        let ask = Message::List;
        let answer = Message::Sessions {
            sessions: Vec::new(),
        };

        let (got, arrivals) = mpsc::channel();
        for (end, read) in [("server", &listening.pipe), ("window", &client)] {
            let mut read = read.try_clone().expect("clone for the reader");
            let got = got.clone();
            std::thread::spawn(move || {
                let _ = got.send((end, read_frame(&mut read).map_err(|e| e.to_string())));
            });
        }
        // Both reads are pending before anything is written.
        std::thread::sleep(std::time::Duration::from_millis(100));
        for (mut write, frame) in [(client, ask.clone()), (listening.pipe, answer.clone())] {
            std::thread::spawn(move || write_frame(&mut write, &frame));
        }

        let mut seen = Vec::new();
        for _ in 0..2 {
            let arrival = arrivals
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("a write waited for the read parked on the same end");
            seen.push(arrival);
        }
        seen.sort_by_key(|(end, _)| *end);
        assert_eq!(seen, vec![("server", Ok(ask)), ("window", Ok(answer))]);
    }

    #[test]
    fn a_window_that_is_cut_off_leaves_its_sessions_detached() {
        let mut hub = MuxHub::new();
        let mine = hub.spawn(&sample_spec("ssh.exe"), 1).unwrap();
        let theirs = hub.spawn(&sample_spec("ssh.exe"), 2).unwrap();
        hub.detach_client(1);
        assert_eq!(hub.attached_client(mine), None);
        assert_eq!(hub.attached_client(theirs), Some(2));
        assert!(
            hub.drop_client(1).is_empty(),
            "the pipe closing afterwards must not kill what was detached"
        );
        assert_eq!(hub.alive(), 2);
        let listed: Vec<u64> = hub.list_detached().iter().map(|snap| snap.id).collect();
        assert_eq!(listed, vec![mine]);
    }

    fn spawned(srv: &mut FakeMuxServer, client: u64, token: u64) -> u64 {
        match &srv.transact_as(
            client,
            Message::Spawn {
                token,
                spec: sample_spec("ssh.exe"),
            },
        )[0]
        {
            Message::Spawned { id, .. } => *id,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn elevated_window_does_not_start_the_mux() {
        assert!(!mux_may_run(true, true), "elevated + enabled must stay off");
        assert!(!mux_may_run(false, true));
        assert!(!mux_may_run(false, false));
        assert!(mux_may_run(true, false));
        // The server entry point uses the same gate. An elevated caller does
        // not reach the pipe.
        assert!(
            run_gated(true).is_err(),
            "an elevated process must not become the mux server"
        );
    }

    /// What `run_mux_server` does with a known elevation bit, before any pipe.
    fn run_gated(elevated: bool) -> Result<(), String> {
        if !mux_may_run(true, elevated) {
            Err("the mux server does not run in an elevated process".into())
        } else {
            Ok(())
        }
    }

    #[test]
    fn later_pipe_instances_are_not_marked_first() {
        let (first, mode) = server_instance_flags(true);
        let (next, mode2) = server_instance_flags(false);
        assert_ne!(first & 0x0008_0000, 0, "the first instance claims the name");
        assert_eq!(
            next & 0x0008_0000,
            0,
            "a second window must be able to create another instance"
        );
        assert_eq!(
            mode & PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_REJECT_REMOTE_CLIENTS
        );
        assert_eq!(
            mode2 & PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_REJECT_REMOTE_CLIENTS
        );
        assert_eq!(pipe_max_instances(), 255);
        let flags = client_file_flags();
        assert_eq!(flags & SECURITY_SQOS_PRESENT, SECURITY_SQOS_PRESENT);
        assert_eq!(flags & SECURITY_IDENTIFICATION, SECURITY_IDENTIFICATION);
        for (end, flags) in [("first", first), ("next", next), ("window", flags)] {
            assert_ne!(
                flags & FILE_FLAG_OVERLAPPED,
                0,
                "the {end} handle must be overlapped: it is read and written at once"
            );
        }
    }

    #[test]
    fn a_foreign_owner_is_not_this_client() {
        let client = b"\x01\x02\x03\x04";
        assert!(owner_is_client(client, client));
        assert!(!owner_is_client(b"\x01\x02\x03\x05", client));
        assert!(!owner_is_client(b"", client));
        assert!(!owner_is_client(client, b""));
    }

    #[test]
    fn disconnecting_one_window_leaves_the_other_session() {
        let mut srv = FakeMuxServer::new();
        let first = spawned(&mut srv, 1, 1);
        let second = spawned(&mut srv, 2, 2);
        srv.disconnect(1);
        assert!(!srv.exit_now, "the other window's session is still alive");
        let replies = srv.transact_as(2, Message::Kill { id: second });
        assert_eq!(replies, vec![Message::Killed { id: second }]);
        let replies = srv.transact_as(2, Message::Kill { id: first });
        assert!(
            matches!(replies[0], Message::Missing { .. }),
            "the disconnected window's session was the one that ended"
        );
        // a detached session of window 1 is visible to window 2 without window 1 leaving
        let kept = spawned(&mut srv, 1, 3);
        srv.transact_as(1, Message::Detach { id: kept });
        let replies = srv.transact_as(2, Message::List);
        let Message::Sessions { sessions } = &replies[0] else {
            panic!("{replies:?}");
        };
        assert_eq!(sessions[0].id, kept);
    }

    #[test]
    fn child_exit_keeps_the_real_status_code() {
        let mut srv = FakeMuxServer::new();
        let id = spawned(&mut srv, 1, 1);
        let msg = srv.child_exited(id, 17);
        assert_eq!(msg, Message::Exit { id, code: 17 });
        assert_ne!(
            match msg {
                Message::Exit { code, .. } => code,
                _ => 0,
            },
            0
        );
        assert!(srv.exit_now);
    }

    #[test]
    fn replay_cut_keeps_arabic_utf8_and_does_not_split_an_escape() {
        // م is D9 85. A cut on the second byte must move to the next character.
        let meem = "\u{0645}".as_bytes();
        assert_eq!(safe_boundary(meem, 1), 2);
        let mut mid = vec![meem[1]];
        mid.extend_from_slice("رحبا".as_bytes());
        let replay = replay_bytes(&mid);
        assert!(std::str::from_utf8(&replay).is_ok(), "{replay:?}");
        assert!(!replay.starts_with(&[meem[1]]));

        // € is three bytes. The cap is not a multiple of three, so a naive
        // drop lands inside a character.
        let glyph = "€".as_bytes();
        assert_eq!(glyph.len(), 3);
        let mut raw = Vec::new();
        while raw.len() < TAIL_MAX + 1 {
            raw.extend_from_slice(glyph);
        }
        let mut tail = Vec::new();
        push_tail(&mut tail, &raw);
        assert!(
            std::str::from_utf8(&tail).is_ok(),
            "replay tail split a character: {tail:?}"
        );
        assert!(tail.len() <= TAIL_MAX);

        // The cut falls inside CSI, which the old drop left as `31m...`.
        let mut raw = vec![b'Z'; 10];
        raw.extend_from_slice(b"\x1b[31m");
        raw.extend(std::iter::repeat_n(b'Q', TAIL_MAX - 3));
        assert_eq!(raw.len(), TAIL_MAX + 12);
        let mut tail = Vec::new();
        push_tail(&mut tail, &raw);
        assert!(
            !tail.starts_with(b"31m") && !tail.starts_with(b"1m") && tail.first() != Some(&b'3'),
            "cut landed inside an escape: {tail:?}"
        );
    }

    #[test]
    fn replay_strips_terminal_queries() {
        let raw = b"hello \x1b[6n\x1b[c\x1b[?u\x1b]10;?\x07world \x1b[31mred";
        let replay = replay_bytes(raw);
        let text = String::from_utf8_lossy(&replay);
        assert!(!replay.windows(3).any(|w| w == b"\x1b[6"), "{text}");
        assert!(!replay.windows(3).any(|w| w == b"\x1b[c"), "{text}");
        assert!(!replay.windows(4).any(|w| w == b"\x1b[?u"), "{text}");
        assert!(!text.contains("10;?"), "{text}");
        assert!(text.contains("hello"));
        assert!(text.contains("world"));
        assert!(text.contains("red"));
        assert!(replay.windows(5).any(|w| w == b"\x1b[31m"));
    }

    /// A reattach feeds the tail through this filter before the new terminal
    /// parses it. Sixel and a Kitty transmit stay, so the picture can come
    /// back. A Kitty protocol query is dropped like `CSI c`, and a transmit
    /// that would answer (`i` set, quiet not 2) is forced to `q=2`.
    #[test]
    fn replay_keeps_images_and_does_not_answer_them() {
        let sixel = b"\x1bPq#1~-\x1b\\";
        let transmit = b"\x1b_Ga=T,f=24,s=1,v=1,i=7;AQID\x1b\\";
        let query = b"\x1b_Ga=q,i=31\x1b\\";
        let already = b"\x1b_Ga=T,i=1,q=2;AQID\x1b\\";
        let mut raw = b"hi ".to_vec();
        raw.extend_from_slice(sixel);
        raw.extend_from_slice(transmit);
        raw.extend_from_slice(query);
        raw.extend_from_slice(already);
        raw.extend_from_slice(b"\x1b[c");
        let replay = replay_bytes(&raw);
        let text = String::from_utf8_lossy(&replay);
        assert!(text.contains("hi "), "{text}");
        assert!(
            replay.windows(sixel.len()).any(|w| w == sixel),
            "sixel dropped: {text}"
        );
        assert!(
            !text.contains("a=q"),
            "kitty query would be answered: {text}"
        );
        assert!(
            !replay.windows(3).any(|w| w == b"\x1b[c"),
            "DA left in the replay: {text}"
        );
        assert!(text.contains("i=7"), "{text}");
        assert!(text.contains("q=2"), "{text}");
        assert!(
            !text.contains("q=0") && !text.contains(",q=1"),
            "a reply-requesting quiet survived: {text}"
        );
        let (mut t, mut p, mut meta, mut carry) = fresh_term();
        let ev = crate::term::process_chunk(&mut p, &mut t, &mut meta, &mut carry, &replay);
        assert!(
            ev.pty_replies.is_empty(),
            "replay wrote into the session: {:?}",
            ev.pty_replies
        );
        assert!(
            meta.images.placement_count() >= 1,
            "the image itself was suppressed"
        );
    }

    fn fresh_term() -> (
        alacritty_terminal::term::Term<alacritty_terminal::event::VoidListener>,
        alacritty_terminal::vte::ansi::Processor,
        crate::term::SessionMeta,
        Vec<u8>,
    ) {
        let size = crate::term::TermSize { cols: 40, rows: 8 };
        let config = alacritty_terminal::term::Config {
            scrolling_history: 10,
            ..alacritty_terminal::term::Config::default()
        };
        (
            alacritty_terminal::term::Term::new(
                config,
                &size,
                alacritty_terminal::event::VoidListener,
            ),
            alacritty_terminal::vte::ansi::Processor::new(),
            crate::term::SessionMeta::default(),
            Vec::new(),
        )
    }
}
