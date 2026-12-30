//! Telnet as a tab: `bayan --telnet <host> [port]` is a stdio↔TCP bridge
//! started in a ConPTY like any other command. No external telnet client
//! (Windows' is an optional feature), no new dependency — `std::net` and
//! a small option negotiator.
//!
//! The server may echo (ECHO, SGA): then the console hands over every key
//! raw and prints nothing itself, which is what hides a password and lets
//! full-screen programs work. Until a server asks for that, the console
//! edits and echoes whole lines, as a plain NVT wants. The window size
//! (NAWS) and the terminal type (TTYPE) are offered when asked for; every
//! other option is refused.

use std::io::Write;

/// The IAC byte and the option verbs the filter answers.
const IAC: u8 = 255;
const SE: u8 = 240;
const SB: u8 = 250;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const DONT: u8 = 254;

/// The options spoken. Everything else is refused.
const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;

/// TTYPE's subnegotiation verbs.
const TTYPE_IS: u8 = 0;
const TTYPE_SEND: u8 = 1;
const TERMINAL: &[u8] = b"XTERM-256COLOR";

/// Longest subnegotiation kept. The one we read is two bytes.
const MAX_SUB: usize = 64;

#[derive(Clone, Copy, Default, PartialEq)]
enum State {
    #[default]
    Data,
    /// The byte after a CR: a NUL there is padding, not text.
    Cr,
    Iac,
    Verb(u8),
    Sub,
    SubIac,
}

/// Server-stream filter: clean data out, answers back. Chunk boundaries
/// carry the state, so a negotiation split across reads still answers once.
/// An option already in the state asked for gets no answer, which is what
/// keeps two ends from acknowledging each other for ever (RFC 854).
#[derive(Default)]
pub struct Negotiator {
    state: State,
    sub: Vec<u8>,
    /// The server echoes what is typed.
    pub server_echo: bool,
    server_sga: bool,
    our_sga: bool,
    our_ttype: bool,
    /// The server wants to hear about window sizes.
    pub our_naws: bool,
}

impl Negotiator {
    pub fn push(&mut self, bytes: &[u8], size: (u16, u16), out: &mut Vec<u8>, reply: &mut Vec<u8>) {
        for &b in bytes {
            self.state = match self.state {
                State::Cr if b == 0 => State::Data,
                State::Data | State::Cr if b == IAC => State::Iac,
                State::Data | State::Cr => {
                    out.push(b);
                    if b == b'\r' {
                        State::Cr
                    } else {
                        State::Data
                    }
                }
                State::Iac => match b {
                    IAC => {
                        out.push(IAC);
                        State::Data
                    }
                    WILL | WONT | DO | DONT => State::Verb(b),
                    SB => {
                        self.sub.clear();
                        State::Sub
                    }
                    // a bare command (NOP, ARE YOU THERE, …): no payload
                    _ => State::Data,
                },
                State::Verb(verb) => {
                    self.negotiate(verb, b, size, reply);
                    State::Data
                }
                State::Sub if b == IAC => State::SubIac,
                State::Sub => {
                    if self.sub.len() < MAX_SUB {
                        self.sub.push(b);
                    }
                    State::Sub
                }
                State::SubIac if b == SE => {
                    if self.our_ttype && self.sub == [TTYPE, TTYPE_SEND] {
                        reply.extend_from_slice(&[IAC, SB, TTYPE, TTYPE_IS]);
                        reply.extend_from_slice(TERMINAL);
                        reply.extend_from_slice(&[IAC, SE]);
                    }
                    State::Data
                }
                State::SubIac => State::Sub,
            };
        }
    }

    fn negotiate(&mut self, verb: u8, option: u8, size: (u16, u16), reply: &mut Vec<u8>) {
        let on = matches!(verb, WILL | DO);
        let ours = matches!(verb, DO | DONT);
        let (yes, no) = if ours { (WILL, WONT) } else { (DO, DONT) };
        let flag = match (ours, option) {
            (false, ECHO) => &mut self.server_echo,
            (false, SGA) => &mut self.server_sga,
            (true, SGA) => &mut self.our_sga,
            (true, TTYPE) => &mut self.our_ttype,
            (true, NAWS) => &mut self.our_naws,
            _ => {
                if on {
                    reply.extend_from_slice(&[IAC, no, option]);
                }
                return;
            }
        };
        if *flag == on {
            return;
        }
        *flag = on;
        reply.extend_from_slice(&[IAC, if on { yes } else { no }, option]);
        if on && ours && option == NAWS {
            reply.extend_from_slice(&naws(size));
        }
    }
}

/// The window-size report. A size byte of 255 is doubled like any other.
fn naws((cols, rows): (u16, u16)) -> Vec<u8> {
    let mut out = vec![IAC, SB, NAWS];
    for b in cols.to_be_bytes().into_iter().chain(rows.to_be_bytes()) {
        out.push(b);
        if b == IAC {
            out.push(IAC);
        }
    }
    out.extend_from_slice(&[IAC, SE]);
    out
}

/// Client-stream escaping: a literal 255 in typed data goes as IAC IAC, and
/// a bare CR (the Enter key in raw mode) as CR NUL, or a strict server waits
/// for the byte that has to follow it.
pub fn escape_client(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 1);
    for (i, &b) in bytes.iter().enumerate() {
        out.push(b);
        if b == IAC {
            out.push(IAC);
        } else if b == b'\r' && bytes.get(i + 1) != Some(&b'\n') {
            out.push(0);
        }
    }
    out
}

/// A typed `host` or `host:port` target. The host piece follows the SSH
/// destination rules (one argv slot, no options, no globs); the port is a
/// nonzero u16. IPv6 literals are out of scope for this form.
pub fn target(query: &str) -> Option<(String, u16)> {
    let query = query.trim();
    let (host, port) = match query.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok()?),
        None => (query, 23),
    };
    (port != 0 && crate::ssh::is_host_name(host)).then(|| (host.to_string(), port))
}

/// The bridge. Returns when the server closes or stdin ends; the pane's
/// ordinary exit path then closes the tab.
pub fn run(host: &str, port: u16) -> Result<(), String> {
    use std::io::Read;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    let console = console::Console::open();
    let stream = match std::net::TcpStream::connect((host, port)) {
        Ok(stream) => stream,
        Err(e) => {
            // This process is a tab: the reason goes in the tab, which stays
            // until a key is pressed. An error box would have no window to
            // belong to.
            console.set_raw(true);
            let line = format!("telnet {host}:{port}: {e}\r\n");
            console::output()
                .write_all(line.as_bytes())
                .map_err(|e| e.to_string())?;
            console::read_keys();
            return Ok(());
        }
    };
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    // Keys, option answers and size reports come from three threads. One
    // lock keeps a report from landing inside another one's bytes.
    let to_server = Arc::new(Mutex::new(stream.try_clone().map_err(|e| e.to_string())?));
    let send = |to: &Mutex<std::net::TcpStream>, bytes: &[u8]| -> std::io::Result<()> {
        to.lock()
            .map_err(|_| std::io::Error::other("the writer stopped"))?
            .write_all(bytes)
    };
    let keys = Arc::clone(&to_server);
    std::thread::Builder::new()
        .name("bayan-telnet-in".into())
        .spawn(move || {
            while let Some(typed) = console::read_keys() {
                if send(&keys, &escape_client(&typed)).is_err() {
                    return;
                }
            }
            if let Ok(to) = keys.lock() {
                let _ = to.shutdown(std::net::Shutdown::Write);
            }
        })
        .map_err(|e| e.to_string())?;
    let wants_size = Arc::new(AtomicBool::new(false));
    let (sizes, sized) = (Arc::clone(&to_server), Arc::clone(&wants_size));
    std::thread::Builder::new()
        .name("bayan-telnet-size".into())
        .spawn(move || {
            let mut last = console::size();
            loop {
                std::thread::sleep(std::time::Duration::from_millis(250));
                let now = console::size();
                if now != last && sized.load(Ordering::Relaxed) {
                    if send(&sizes, &naws(now)).is_err() {
                        return;
                    }
                    last = now;
                }
            }
        })
        .map_err(|e| e.to_string())?;

    let mut reader = stream;
    let mut options = Negotiator::default();
    let mut raw = false;
    let mut buf = [0u8; 4096];
    let mut out = Vec::new();
    let mut reply = Vec::new();
    let mut stdout = console::output();
    // The thread reading keys may be parked in the console for good, so it is
    // not joined: returning ends the process, and the tab with it.
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            // reset by the server: the same end as a close
            Err(_) => return Ok(()),
        };
        out.clear();
        reply.clear();
        options.push(&buf[..n], console::size(), &mut out, &mut reply);
        if options.server_echo != raw {
            // Before the answer goes out: what the server prints next may
            // already be a password prompt.
            raw = options.server_echo;
            console.set_raw(raw);
        }
        if !reply.is_empty() {
            send(&to_server, &reply).map_err(|e| e.to_string())?;
        }
        wants_size.store(options.our_naws, Ordering::Relaxed);
        if !out.is_empty() {
            stdout.write_all(&out).map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
        }
    }
}

/// The console side: its modes, its size, and reads and writes that carry
/// whatever bytes a server sends. `std`'s console handles stop the bridge on
/// output that is not UTF-8 and take Ctrl+Z for the end of input.
#[cfg(windows)]
mod console {
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetConsoleScreenBufferInfo, GetStdHandle, ReadConsoleW, SetConsoleMode,
        SetConsoleOutputCP, CONSOLE_SCREEN_BUFFER_INFO, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT,
        ENABLE_PROCESSED_INPUT, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    const UTF8: u32 = 65001;

    fn handle(which: STD_HANDLE) -> Option<HANDLE> {
        // SAFETY: takes a constant and returns a handle this process does not own.
        let h = unsafe { GetStdHandle(which) };
        (!h.is_null() && h != INVALID_HANDLE_VALUE).then_some(h)
    }

    fn mode(h: HANDLE) -> Option<u32> {
        let mut mode = 0;
        // SAFETY: `h` is a standard handle; `mode` is a live local.
        (unsafe { GetConsoleMode(h, &mut mode) } != 0).then_some(mode)
    }

    /// The input handle and the mode it started with; `None` for a pipe.
    pub struct Console(Option<(usize, u32)>);

    impl Console {
        pub fn open() -> Self {
            if let Some((h, was)) = handle(STD_OUTPUT_HANDLE).and_then(|h| Some((h, mode(h)?))) {
                let vt = was | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
                // SAFETY: a console output handle and plain flags. The code
                // page belongs to this pane's own console.
                unsafe {
                    SetConsoleMode(h, vt);
                    SetConsoleOutputCP(UTF8);
                }
            }
            Self(handle(STD_INPUT_HANDLE).and_then(|h| Some((h as usize, mode(h)?))))
        }

        /// Raw hands over each key as it is pressed, Ctrl+C included, and
        /// prints nothing. A read already waiting picks the new mode up at
        /// its next call, so the line being typed is finished as a line.
        pub fn set_raw(&self, raw: bool) {
            let Some((h, was)) = self.0 else { return };
            let mode = if raw {
                (was & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT))
                    | ENABLE_VIRTUAL_TERMINAL_INPUT
            } else {
                was
            };
            // SAFETY: the console input handle found by `open`, plain flags.
            unsafe { SetConsoleMode(h as HANDLE, mode) };
        }
    }

    pub fn size() -> (u16, u16) {
        let info = handle(STD_OUTPUT_HANDLE).and_then(|h| {
            let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
            // SAFETY: a standard handle and a live local the call fills.
            (unsafe { GetConsoleScreenBufferInfo(h, &mut info) } != 0).then_some(info)
        });
        info.map_or((80, 24), |i| {
            let w = i.srWindow;
            (
                (w.Right - w.Left + 1).max(1) as u16,
                (w.Bottom - w.Top + 1).max(1) as u16,
            )
        })
    }

    /// The next keys as UTF-8, or `None` at the end of the input.
    pub fn read_keys() -> Option<Vec<u8>> {
        use std::io::Read;
        let h = handle(STD_INPUT_HANDLE)?;
        if mode(h).is_none() {
            let mut buf = vec![0u8; 4096];
            let n = std::io::stdin().read(&mut buf).ok()?;
            buf.truncate(n);
            return (n > 0).then_some(buf);
        }
        let mut units: Vec<u16> = Vec::new();
        loop {
            let mut buf = [0u16; 1024];
            let mut got = 0u32;
            // SAFETY: `buf` holds the number of units passed; `got` is a live
            // local; a null control asks for the default read.
            let ok = unsafe {
                ReadConsoleW(
                    h,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut got,
                    std::ptr::null(),
                )
            };
            if ok == 0 {
                return None;
            }
            units.extend_from_slice(&buf[..got as usize]);
            // half of a surrogate pair: its other half is the next unit
            let half = units.last().is_some_and(|u| (0xD800..0xDC00).contains(u));
            if !units.is_empty() && !half {
                return Some(String::from_utf16_lossy(&units).into_bytes());
            }
        }
    }

    /// Standard output as a plain byte sink. The console decodes UTF-8 itself
    /// and shows a byte that is not as a replacement character.
    pub fn output() -> impl std::io::Write {
        use std::os::windows::io::AsHandle;
        std::io::stdout()
            .as_handle()
            .try_clone_to_owned()
            .map(std::fs::File::from)
            .map_or_else(
                |_| Box::new(std::io::stdout()) as Box<dyn std::io::Write>,
                |file| Box::new(file),
            )
    }
}

#[cfg(not(windows))]
mod console {
    pub struct Console;

    impl Console {
        pub fn open() -> Self {
            Self
        }
        pub fn set_raw(&self, _raw: bool) {}
    }

    pub fn size() -> (u16, u16) {
        (80, 24)
    }

    pub fn read_keys() -> Option<Vec<u8>> {
        use std::io::Read;
        let mut buf = vec![0u8; 4096];
        let n = std::io::stdin().read(&mut buf).ok()?;
        buf.truncate(n);
        (n > 0).then_some(buf)
    }

    pub fn output() -> impl std::io::Write {
        std::io::stdout()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push(n: &mut Negotiator, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut out = Vec::new();
        let mut reply = Vec::new();
        n.push(bytes, (120, 30), &mut out, &mut reply);
        (out, reply)
    }

    #[test]
    fn unknown_options_are_refused_and_data_passes_through() {
        let mut n = Negotiator::default();
        // DO LINEMODE → WONT; WILL STATUS → DONT
        let (out, reply) = push(&mut n, &[IAC, DO, 34, b'h', b'i', IAC, WILL, 5]);
        assert_eq!(out, b"hi");
        assert_eq!(reply, vec![IAC, WONT, 34, IAC, DONT, 5]);
        // the client never echoes for the server
        assert_eq!(push(&mut n, &[IAC, DO, ECHO]).1, [IAC, WONT, ECHO]);
        // WONT/DONT of something never agreed are acknowledged by silence
        let (out, reply) = push(&mut n, &[IAC, WONT, 5, IAC, DONT, 34, b'!']);
        assert_eq!(out, b"!");
        assert!(reply.is_empty());
    }

    #[test]
    fn a_server_that_echoes_takes_the_echo_over_and_gives_it_back() {
        let mut n = Negotiator::default();
        assert!(!n.server_echo);
        let (_, reply) = push(&mut n, &[IAC, WILL, ECHO, IAC, WILL, SGA]);
        assert_eq!(reply, [IAC, DO, ECHO, IAC, DO, SGA]);
        assert!(n.server_echo);
        // said twice, answered once: no acknowledgement loop
        assert!(push(&mut n, &[IAC, WILL, ECHO]).1.is_empty());
        assert_eq!(push(&mut n, &[IAC, WONT, ECHO]).1, [IAC, DONT, ECHO]);
        assert!(!n.server_echo);
    }

    #[test]
    fn the_size_and_the_terminal_type_go_out_when_asked_for() {
        let mut n = Negotiator::default();
        let (_, reply) = push(&mut n, &[IAC, DO, NAWS]);
        assert_eq!(
            reply,
            [IAC, WILL, NAWS, IAC, SB, NAWS, 0, 120, 0, 30, IAC, SE]
        );
        assert!(n.our_naws);
        assert_eq!(
            naws((255, 24)),
            [IAC, SB, NAWS, 0, IAC, IAC, 0, 24, IAC, SE]
        );
        // a SEND before TTYPE was agreed is stripped, not answered
        let send = [IAC, SB, TTYPE, TTYPE_SEND, IAC, SE];
        assert!(push(&mut n, &send).1.is_empty());
        assert_eq!(push(&mut n, &[IAC, DO, TTYPE]).1, [IAC, WILL, TTYPE]);
        let (out, reply) = push(&mut n, &send);
        assert!(out.is_empty());
        assert_eq!(reply[..4], [IAC, SB, TTYPE, TTYPE_IS]);
        assert_eq!(&reply[4..reply.len() - 2], TERMINAL);
    }

    #[test]
    fn escaped_iac_is_data_and_subnegotiations_are_stripped() {
        let mut n = Negotiator::default();
        let (out, reply) = push(&mut n, &[IAC, IAC, b'x']);
        assert_eq!(out, vec![IAC, b'x']);
        assert!(reply.is_empty());
        // SB NEW-ENVIRON … IAC SE, with an escaped IAC inside
        let (out, reply) = push(&mut n, &[IAC, SB, 39, 1, 2, IAC, IAC, 3, IAC, SE, b'y']);
        assert_eq!(out, b"y");
        assert!(reply.is_empty());
        // CR NUL is a bare CR, also when the read ends between the two
        assert_eq!(push(&mut n, b"a\r").0, b"a\r");
        assert_eq!(push(&mut n, b"\0b\r\n\0").0, b"b\r\n\0");
    }

    #[test]
    fn a_negotiation_split_across_reads_answers_once() {
        let mut n = Negotiator::default();
        let (out, reply) = push(&mut n, &[b'a', IAC]);
        assert_eq!(out, b"a");
        assert!(reply.is_empty());
        let (out, reply) = push(&mut n, &[DO]);
        assert!(out.is_empty());
        assert!(reply.is_empty());
        let (out, reply) = push(&mut n, &[1, b'b']);
        assert_eq!(out, b"b");
        assert_eq!(reply, vec![IAC, WONT, 1]);
    }

    #[test]
    fn client_data_escapes_every_255_and_completes_a_bare_return() {
        assert_eq!(escape_client(b"abc"), b"abc");
        assert_eq!(escape_client(&[1, IAC, 2]), vec![1, IAC, IAC, 2]);
        assert_eq!(escape_client(b"\r"), b"\r\0");
        assert_eq!(escape_client(b"ls\r\n"), b"ls\r\n");
    }

    #[test]
    fn targets_parse_host_and_port_and_refuse_unsafe_pieces() {
        assert_eq!(target("example.com"), Some(("example.com".into(), 23)));
        assert_eq!(
            target("example.com:2323"),
            Some(("example.com".into(), 2323))
        );
        assert_eq!(target("  host  "), Some(("host".into(), 23)));
        assert!(target("").is_none());
        assert!(target("-oProxyCommand=evil").is_none());
        assert!(target("a b").is_none());
        assert!(target("host:0").is_none());
        assert!(target("host:99999").is_none());
        assert!(target("host:abc").is_none());
        assert!(target("user@host").is_none());
    }
}
